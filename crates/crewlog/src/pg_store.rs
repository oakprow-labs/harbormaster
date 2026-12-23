use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgConnection, PgPoolOptions, PgRow};
use sqlx::{AssertSqlSafe, ConnectOptions, Connection, PgPool, Row};
use tokio::sync::Mutex;
use tokio::time::{sleep, timeout};

use crate::{Error, Note, Store, Task, numbered_placeholders};

const SCHEMA: [&str; 3] = [
    "CREATE TABLE IF NOT EXISTS notes (
        id TEXT PRIMARY KEY,
        ts BIGINT NOT NULL,
        author TEXT NOT NULL,
        kind TEXT NOT NULL,
        body TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS tasks (
        id TEXT PRIMARY KEY,
        title TEXT NOT NULL,
        state TEXT NOT NULL,
        owner TEXT,
        version BIGINT NOT NULL,
        lease_until BIGINT
    )",
    "ALTER TABLE tasks ADD COLUMN IF NOT EXISTS lease_until BIGINT",
];

/// First half of the advisory lock's key, "HARB" in ASCII. It must never change:
/// two versions that ask for different locks do not keep each other out.
const LOCK_CLASS: i32 = i32::from_be_bytes(*b"HARB");
/// How long to ask for the lock. A server killed in the middle of a statement keeps
/// it until Postgres has finished that statement.
const LOCK_WAIT: Duration = Duration::from_secs(10);
const LOCK_RETRY: Duration = Duration::from_millis(250);
const PING_WAIT: Duration = Duration::from_secs(5);

/// Store backed by Postgres through a `sqlx` connection pool.
pub struct PgStore {
    pool: PgPool,
    /// Set by [`hold`](PgStore::hold); from then on no write uses the pool.
    holding: AtomicBool,
    /// The connection that has the lock. `None` until it is first taken, and after
    /// it was lost.
    holder: Mutex<Option<PgConnection>>,
}

fn backend(e: sqlx::Error) -> Error {
    Error::Backend(e.to_string())
}

fn note(row: &PgRow) -> Result<Note, sqlx::Error> {
    Ok(Note::new(
        row.try_get::<String, _>(0)?,
        row.try_get::<i64, _>(1)?,
        row.try_get::<String, _>(2)?,
        row.try_get::<String, _>(3)?,
        row.try_get::<String, _>(4)?,
    ))
}

fn task(row: &PgRow) -> Result<Task, sqlx::Error> {
    Ok(Task {
        id: row.try_get(0)?,
        title: row.try_get(1)?,
        state: row.try_get(2)?,
        owner: row.try_get(3)?,
        version: row.try_get(4)?,
        lease_until: row.try_get(5)?,
    })
}

impl PgStore {
    /// Connects to the database in `url` (for example `postgres://user@host/db`).
    pub async fn open(url: &str) -> Result<Self, Error> {
        let opts: PgConnectOptions = url.parse().map_err(backend)?;
        Self::with_options(opts).await
    }

    /// Like [`open`](Self::open), but creates `schema` and keeps every table in it.
    /// Used by tests so they do not share rows.
    pub async fn open_in_schema(url: &str, schema: &str) -> Result<Self, Error> {
        if !schema
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(Error::Config(format!("bad schema name {schema:?}")));
        }
        let admin = Self::open(url).await?;
        sqlx::query(AssertSqlSafe(format!(
            "CREATE SCHEMA IF NOT EXISTS {schema}"
        )))
        .execute(&admin.pool)
        .await
        .map_err(backend)?;
        let opts: PgConnectOptions = url.parse().map_err(backend)?;
        Self::with_options(opts.options([("search_path", schema)])).await
    }

    async fn with_options(opts: PgConnectOptions) -> Result<Self, Error> {
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .acquire_timeout(Duration::from_secs(5))
            .connect_with(opts)
            .await
            .map_err(backend)?;
        Ok(Self {
            pool,
            holding: AtomicBool::new(false),
            holder: Mutex::new(None),
        })
    }

    /// Keeps every other holder off these tables; see [`Db::hold`](crate::Db::hold).
    ///
    /// The lock belongs to one connection, and all later writes use that connection,
    /// so a write cannot happen without the lock. The key is the schema the tables
    /// are in: stores in two schemas of one database do not meet.
    pub async fn hold(&self) -> Result<(), Error> {
        self.holding.store(true, Ordering::SeqCst);
        self.locked(&mut *self.holder.lock().await).await?;
        Ok(())
    }

    /// The connection that has the lock, after taking the lock again if it was lost.
    async fn locked<'a>(
        &self,
        holder: &'a mut Option<PgConnection>,
    ) -> Result<&'a mut PgConnection, Error> {
        if let Some(mut conn) = holder.take()
            && matches!(timeout(PING_WAIT, conn.ping()).await, Ok(Ok(())))
        {
            return Ok(holder.insert(conn));
        }
        let conn = self.take_lock().await?;
        Ok(holder.insert(conn))
    }

    async fn take_lock(&self) -> Result<PgConnection, Error> {
        let mut reason = "cannot lock the database: no answer from Postgres".to_owned();
        let asking = timeout(LOCK_WAIT, async {
            loop {
                match self.try_lock().await {
                    Ok(Some(conn)) => return conn,
                    Ok(None) => {
                        reason = "another harbormaster server is using this database".into();
                    }
                    Err(e) => reason = format!("cannot lock the database: {e}"),
                }
                sleep(LOCK_RETRY).await;
            }
        })
        .await;
        asking.map_err(|_| Error::NotHeld(reason))
    }

    async fn try_lock(&self) -> Result<Option<PgConnection>, sqlx::Error> {
        let mut conn = self.pool.connect_options().connect().await?;
        let locked: Option<bool> = sqlx::query_scalar(
            "SELECT pg_try_advisory_lock($1, (
               SELECT oid::int4 FROM pg_namespace WHERE nspname = current_schema()))",
        )
        .bind(LOCK_CLASS)
        .fetch_one(&mut conn)
        .await?;
        match locked {
            Some(true) => Ok(Some(conn)),
            Some(false) => Ok(None),
            None => Err(sqlx::Error::Configuration(
                "the schema in the database URL does not exist".into(),
            )),
        }
    }

    async fn like(&self, pattern: &str) -> Result<Vec<Note>, Error> {
        let sql = numbered_placeholders(
            "SELECT id, ts, author, kind, body FROM notes
             WHERE lower(body) LIKE lower(?) ESCAPE '\\' ORDER BY ts, id",
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(pattern)
            .fetch_all(&self.pool)
            .await
            .map_err(backend)?;
        rows.iter()
            .map(note)
            .collect::<Result<_, _>>()
            .map_err(backend)
    }

    async fn run(
        &self,
        sql: &str,
        bind: impl FnOnce(Query<'_>) -> Query<'_>,
    ) -> Result<u64, Error> {
        let sql = numbered_placeholders(sql);
        let query = bind(sqlx::query(AssertSqlSafe(sql)));
        let done = if self.holding.load(Ordering::SeqCst) {
            let mut holder = self.holder.lock().await;
            query.execute(self.locked(&mut holder).await?).await
        } else {
            query.execute(&self.pool).await
        };
        done.map(|r| r.rows_affected()).map_err(backend)
    }
}

type Query<'q> = sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>;

impl Store for PgStore {
    async fn migrate(&self) -> Result<(), Error> {
        for sql in SCHEMA {
            self.run(sql, |q| q).await?;
        }
        Ok(())
    }

    async fn insert_note(&self, n: &Note) -> Result<(), Error> {
        crate::check_note(n)?;
        self.run(
            "INSERT INTO notes (id, ts, author, kind, body) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (id) DO NOTHING",
            |q| {
                q.bind(&n.id)
                    .bind(n.ts)
                    .bind(&n.author)
                    .bind(&n.kind)
                    .bind(&n.body)
            },
        )
        .await
        .map(drop)
    }

    async fn get_note(&self, id: &str) -> Result<Option<Note>, Error> {
        let sql =
            numbered_placeholders("SELECT id, ts, author, kind, body FROM notes WHERE id = ?");
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(backend)?;
        row.as_ref().map(note).transpose().map_err(backend)
    }

    async fn count_notes(&self) -> Result<i64, Error> {
        sqlx::query_scalar("SELECT COUNT(*) FROM notes")
            .fetch_one(&self.pool)
            .await
            .map_err(backend)
    }

    async fn search_notes(&self, keyword: &str) -> Result<Vec<Note>, Error> {
        self.like(&crate::contains_pattern(keyword)).await
    }

    async fn search_notes_pattern(&self, pattern: &str) -> Result<Vec<Note>, Error> {
        self.like(pattern).await
    }

    async fn insert_task(&self, id: &str, title: &str) -> Result<(), Error> {
        crate::check_task(id, title)?;
        self.run(
            "INSERT INTO tasks (id, title, state, owner, version) VALUES (?, ?, 'open', NULL, 0)",
            |q| q.bind(id).bind(title),
        )
        .await
        .map(drop)
    }

    async fn get_task(&self, id: &str) -> Result<Option<Task>, Error> {
        let sql = numbered_placeholders(
            "SELECT id, title, state, owner, version, lease_until FROM tasks WHERE id = ?",
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(backend)?;
        row.as_ref().map(task).transpose().map_err(backend)
    }

    async fn claim_task_leased(
        &self,
        id: &str,
        owner: &str,
        expected_version: i64,
        now: i64,
        ttl: i64,
    ) -> Result<bool, Error> {
        crate::check_text("owner", owner)?;
        let until = crate::lease_end(now, ttl)?;
        let changed = self
            .run(
                "UPDATE tasks SET owner = ?, state = 'claimed', version = version + 1,
                 lease_until = ? WHERE id = ? AND version = ?
                 AND state = 'open'",
                |q| q.bind(owner).bind(until).bind(id).bind(expected_version),
            )
            .await?;
        Ok(changed == 1)
    }

    async fn renew_lease(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
        ttl: i64,
    ) -> Result<bool, Error> {
        let until = crate::lease_end(now, ttl)?;
        let changed = self
            .run(
                "UPDATE tasks SET lease_until = ?
                 WHERE id = ? AND owner = ? AND version = ? AND state = 'claimed'
                 AND lease_until IS NOT NULL AND lease_until > ?",
                |q| q.bind(until).bind(id).bind(owner).bind(version).bind(now),
            )
            .await?;
        Ok(changed == 1)
    }

    async fn reclaim_expired(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
        ttl: i64,
    ) -> Result<bool, Error> {
        crate::check_text("owner", owner)?;
        let until = crate::lease_end(now, ttl)?;
        let changed = self
            .run(
                "UPDATE tasks SET owner = ?, version = version + 1, lease_until = ?
                 WHERE id = ? AND version = ? AND state = 'claimed'
                 AND lease_until IS NOT NULL AND lease_until <= ?",
                |q| q.bind(owner).bind(until).bind(id).bind(version).bind(now),
            )
            .await?;
        Ok(changed == 1)
    }

    async fn list_tasks(&self, state: Option<&str>) -> Result<Vec<Task>, Error> {
        let rows =
            match state {
                None => sqlx::query(
                    "SELECT id, title, state, owner, version, lease_until FROM tasks ORDER BY id",
                )
                .fetch_all(&self.pool)
                .await,
                Some(st) => {
                    sqlx::query(
                        "SELECT id, title, state, owner, version, lease_until FROM tasks
                     WHERE state = $1 ORDER BY id",
                    )
                    .bind(st)
                    .fetch_all(&self.pool)
                    .await
                }
            }
            .map_err(backend)?;
        rows.iter()
            .map(task)
            .collect::<Result<_, _>>()
            .map_err(backend)
    }

    async fn finish_task(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
        outcome: &str,
    ) -> Result<bool, Error> {
        crate::check_outcome(outcome)?;
        let changed = self
            .run(
                "UPDATE tasks SET state = ?, lease_until = NULL
                 WHERE id = ? AND owner = ? AND version = ? AND state = 'claimed'
                 AND (lease_until IS NULL OR lease_until > ?)",
                |q| q.bind(outcome).bind(id).bind(owner).bind(version).bind(now),
            )
            .await?;
        Ok(changed == 1)
    }

    async fn release_task(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
    ) -> Result<bool, Error> {
        let changed = self
            .run(
                "UPDATE tasks SET state = 'open', owner = NULL, version = version + 1,
                 lease_until = NULL
                 WHERE id = ? AND owner = ? AND version = ? AND state = 'claimed'
                 AND (lease_until IS NULL OR lease_until > ?)",
                |q| q.bind(id).bind(owner).bind(version).bind(now),
            )
            .await?;
        Ok(changed == 1)
    }

    async fn insert_note_fenced(
        &self,
        n: &Note,
        task_id: &str,
        owner: &str,
        version: i64,
        now: i64,
    ) -> Result<bool, Error> {
        crate::check_note(n)?;
        let changed = self
            .run(
                "INSERT INTO notes (id, ts, author, kind, body)
                 SELECT ?, ?, ?, ?, ? WHERE EXISTS (
                   SELECT 1 FROM tasks WHERE id = ? AND owner = ? AND version = ?
                   AND state = 'claimed' AND (lease_until IS NULL OR lease_until > ?))
                 ON CONFLICT (id) DO NOTHING",
                |q| {
                    q.bind(&n.id)
                        .bind(n.ts)
                        .bind(&n.author)
                        .bind(&n.kind)
                        .bind(&n.body)
                        .bind(task_id)
                        .bind(owner)
                        .bind(version)
                        .bind(now)
                },
            )
            .await?;
        Ok(changed == 1 || self.get_note(&n.id).await?.is_some())
    }
}
