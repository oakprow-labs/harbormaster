use std::future::poll_fn;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgConnection, PgExecutor, PgPoolOptions, PgRow};
use sqlx::{AssertSqlSafe, ConnectOptions, Connection, PgPool, Postgres, Row, Transaction};
use tokio::sync::{Mutex, oneshot};
use tokio::task::yield_now;
use tokio::time::{sleep, timeout};

use crate::readers::Readers;
use crate::schema::{self, SCHEMA_NUMBER, Step};
use crate::{
    Blocker, Claims, Created, Error, Failure, FailureEvent, FailureFilter, Lesson, LessonFilter,
    Link, NEW_REPO, NOTE_START_CHARS, NewTask, NextFilter, NextTask, Note, NoteFilter, NoteSummary,
    Repo, RepoLimit, RestoreRows, Restored, Snapshot, SnapshotRow, Store, Task, TaskEnd, failures,
    indexes, json, links, numbered_placeholders,
};

/// Tables from before the schema had a number. The lock is taken in the order a fenced
/// note takes its own, so an upgrade and a writer cannot deadlock.
const SCHEMA: [&str; 4] = [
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
    "LOCK TABLE notes, tasks IN ACCESS EXCLUSIVE MODE",
    "ALTER TABLE tasks ADD COLUMN IF NOT EXISTS lease_until BIGINT",
];

pub(crate) const STEPS: [Step; SCHEMA_NUMBER as usize] = [
    &["CREATE TABLE IF NOT EXISTS schema_version (
        id INTEGER PRIMARY KEY,
        version BIGINT NOT NULL
    )"],
    &[
        "ALTER TABLE tasks
           ADD COLUMN repo TEXT,
           ADD COLUMN assignee TEXT,
           ADD COLUMN created_by TEXT,
           ADD COLUMN created_at BIGINT,
           ADD COLUMN updated_at BIGINT,
           ADD COLUMN brief TEXT",
        "ALTER TABLE notes
           ADD COLUMN task TEXT,
           ADD COLUMN received_at BIGINT",
    ],
    &["CREATE TABLE IF NOT EXISTS repo_limits (
        repo TEXT PRIMARY KEY,
        max_claims BIGINT NOT NULL
    )"],
    &["CREATE TABLE IF NOT EXISTS task_blockers (
        task TEXT NOT NULL,
        blocker TEXT NOT NULL,
        PRIMARY KEY (task, blocker)
    )"],
    // No table changes. From this number on a task can be `cancelled`, which an older
    // build must not meet (ADR 0068).
    &[],
    &["CREATE TABLE IF NOT EXISTS task_ends (
        task TEXT NOT NULL,
        version BIGINT NOT NULL,
        state TEXT NOT NULL,
        owner TEXT,
        ended_at BIGINT,
        PRIMARY KEY (task, version)
    )"],
    &[
        "CREATE TABLE IF NOT EXISTS failures (
            id TEXT PRIMARY KEY,
            task TEXT NOT NULL,
            claim_version BIGINT NOT NULL,
            kind TEXT NOT NULL,
            author TEXT NOT NULL,
            ts BIGINT NOT NULL,
            start_commit TEXT NOT NULL,
            fingerprint TEXT NOT NULL,
            summary TEXT NOT NULL,
            files TEXT NOT NULL,
            parent TEXT
        )",
        "CREATE TABLE IF NOT EXISTS failure_events (
            id TEXT PRIMARY KEY,
            failure TEXT NOT NULL,
            ts BIGINT NOT NULL,
            what TEXT NOT NULL,
            author TEXT NOT NULL,
            result TEXT NOT NULL
        )",
        "CREATE TABLE IF NOT EXISTS lessons (
            id TEXT PRIMARY KEY,
            failure TEXT NOT NULL,
            repo TEXT NOT NULL,
            paths TEXT NOT NULL,
            text TEXT NOT NULL,
            state TEXT NOT NULL,
            times_shown BIGINT NOT NULL,
            times_failed_after BIGINT NOT NULL,
            test TEXT
        )",
    ],
];

/// The columns `failure` reads.
const FAILURE: &str = "id, task, claim_version, kind, author, ts, start_commit, fingerprint,
     summary, files, parent";

/// The columns `failure_event` reads.
const FAILURE_EVENT: &str = "id, failure, ts, what, author, result";

/// The columns `lesson` reads.
const LESSON: &str = "id, failure, repo, paths, text, state, times_shown, times_failed_after, test";

/// One more of a count of a lesson, which stops at the largest number.
fn count_one(column: &str, marker: &str) -> String {
    format!(
        "UPDATE lessons SET {column} =
         CASE WHEN {column} < 9223372036854775807 THEN {column} + 1 ELSE {column} END
         WHERE id = {marker}"
    )
}

/// The columns `note` reads.
const NOTE: &str = "id, ts, author, kind, body, task, received_at";
/// The columns `stored_task` reads, but for the last one, which is the brief.
const TASK: &str = "id, title, state, owner, version, lease_until, repo, assignee,
     created_by, created_at, updated_at";

/// Whether the task is for the owner, who is bound twice, as in `crate::is_for`.
const FOR_OWNER: &str = "(assignee IS NULL OR assignee = ?
     OR substr(?, 1, length(assignee) + 1) = assignee || '/')";

/// Whether the task's repo has no limit or a place left at the time that is bound.
const HAS_ROOM: &str = "NOT EXISTS (SELECT 1 FROM repo_limits l WHERE l.repo = tasks.repo
     AND l.max_claims <= (SELECT COUNT(*) FROM tasks c WHERE c.repo = l.repo
       AND c.state = 'claimed' AND c.state NOT IN ('done', 'failed', 'cancelled')
       AND (c.lease_until IS NULL OR c.lease_until > ?)))";

/// Whether the id in `$1` is in no link.
const NOT_IN_A_LINK: &str =
    "NOT EXISTS (SELECT 1 FROM task_blockers WHERE task = $1 OR blocker = $1)";

/// Whether the task's repo has room at the time that is bound, working the full repos out
/// once.
const NEXT_ROOM: &str = "(tasks.repo IS NULL OR tasks.repo NOT IN (SELECT l.repo FROM repo_limits l
     WHERE l.repo IS NOT NULL AND l.max_claims <= (SELECT COUNT(*) FROM tasks c WHERE c.repo = l.repo
       AND c.state = 'claimed' AND c.state NOT IN ('done', 'failed', 'cancelled')
       AND (c.lease_until IS NULL OR c.lease_until > ?))))";

/// Begins a claim, or the creation of a task with links. At a stricter level a claim would
/// count what was there before the wait. Postgres ends the connection of a program that stops
/// in the middle of one: it would keep the lock, and a server that waits for it does no other
/// write.
const BEGIN_WRITE: &str = "BEGIN ISOLATION LEVEL READ COMMITTED;
     SET LOCAL lock_timeout = '5s';
     SET LOCAL idle_in_transaction_session_timeout = '3s'";

/// Gives a row if there is such a task, and locks the limit of its repo if it has one.
/// `tasks` comes first, as in an upgrade, so that the two cannot deadlock.
const LOCK_LIMIT: &str = "SELECT (SELECT 1 FROM repo_limits l WHERE l.repo = t.repo FOR UPDATE)
     FROM tasks t WHERE t.id = $1";

const IN_USE: &str = "another harbormaster server is using this database";

/// First half of the advisory lock's key, "HARB" in ASCII. It must never change:
/// two versions that ask for different locks do not keep each other out.
const LOCK_CLASS: i32 = i32::from_be_bytes(*b"HARB");
/// How long to ask for the lock. A server killed in the middle of a statement keeps
/// it until Postgres has finished that statement.
const LOCK_WAIT: Duration = Duration::from_secs(10);
const LOCK_RETRY: Duration = Duration::from_millis(250);
/// Postgres's code for a `lock_timeout` that ran out.
const LOCK_NOT_AVAILABLE: &str = "55P03";
/// Postgres's codes for text it cannot store, such as U+0000, and for an id that is too
/// long for its index.
const CHARACTER_NOT_IN_REPERTOIRE: &str = "22021";
const PROGRAM_LIMIT_EXCEEDED: &str = "54000";
const PING_WAIT: Duration = Duration::from_secs(5);

/// Store backed by Postgres through a `sqlx` connection pool.
pub struct PgStore {
    pool: PgPool,
    /// Set by [`hold`](PgStore::hold); from then on no write uses the pool.
    holding: AtomicBool,
    /// The connection that has the lock. `None` until it is first taken, and after
    /// it was lost.
    holder: Mutex<Option<PgConnection>>,
    /// Threads on which the rows of a backup are written.
    writers: Arc<Readers>,
}

fn backend(e: sqlx::Error) -> Error {
    Error::Backend(e.to_string())
}

fn note(row: &PgRow) -> Result<Note, sqlx::Error> {
    Ok(Note {
        id: row.try_get(0)?,
        ts: row.try_get(1)?,
        author: row.try_get(2)?,
        kind: row.try_get(3)?,
        body: row.try_get(4)?,
        task: row.try_get(5)?,
        received_at: row.try_get(6)?,
    })
}

fn summary(row: &PgRow) -> Result<NoteSummary, sqlx::Error> {
    Ok(NoteSummary {
        id: row.try_get(0)?,
        ts: row.try_get(1)?,
        author: row.try_get(2)?,
        kind: row.try_get(3)?,
        task: row.try_get(4)?,
        received_at: row.try_get(5)?,
        body_start: row.try_get(6)?,
        body_bytes: row.try_get::<i64, _>(7)?.unsigned_abs(),
    })
}

/// A task as its row is, without its blockers.
fn stored_task(row: &PgRow) -> Result<Task, sqlx::Error> {
    Ok(Task {
        id: row.try_get(0)?,
        title: row.try_get(1)?,
        state: row.try_get(2)?,
        owner: row.try_get(3)?,
        version: row.try_get(4)?,
        lease_until: row.try_get(5)?,
        repo: row.try_get(6)?,
        assignee: row.try_get(7)?,
        created_by: row.try_get(8)?,
        created_at: row.try_get(9)?,
        updated_at: row.try_get(10)?,
        brief: row.try_get(11)?,
        blocked_by: Vec::new(),
    })
}

/// A row of `links::select`: the task as a caller sees it, and one of its blockers.
fn task(row: &PgRow) -> Result<(Task, Option<Blocker>), sqlx::Error> {
    let mut task = stored_task(row)?;
    task.state = row.try_get(12)?;
    let blocker = match row.try_get(13)? {
        Some(id) => Some(Blocker {
            id,
            state: row.try_get(14)?,
        }),
        None => None,
    };
    Ok((task, blocker))
}

fn tasks(rows: &[PgRow]) -> Result<Vec<Task>, Error> {
    let rows = rows.iter().map(task).collect::<Result<_, _>>();
    rows.map(links::gather).map_err(backend)
}

/// What makes a task ready to be claimed or taken over. The markers are, in order: the
/// time, the owner twice, the time again.
fn next_ready() -> String {
    format!(
        "tasks.state NOT IN ('done', 'failed', 'cancelled')
         AND (tasks.state = 'open' OR (tasks.state = 'claimed'
           AND tasks.lease_until IS NOT NULL AND tasks.lease_until <= ?))
         AND tasks.version < {}
         AND NOT {} AND {FOR_OWNER} AND {NEXT_ROOM}",
        i64::MAX,
        links::waits("tasks")
    )
}

/// Reads the whole first ready task, with its brief and blockers, in one statement. The id
/// is chosen in a query of its own, so its limit does not cut the blockers.
fn next_pick_sql(repo: Option<&str>) -> String {
    let ready = next_ready();
    let repo_cond = if repo.is_some() {
        " AND tasks.repo = ?"
    } else {
        ""
    };
    let pick = format!(
        "SELECT tasks.id AS id,
         CASE WHEN tasks.assignee IS NULL THEN 1 ELSE 0 END AS assignee_rank,
         CASE WHEN tasks.updated_at IS NULL THEN 0 ELSE 1 END AS updated_null,
         tasks.updated_at AS updated_at
         FROM tasks WHERE {ready}{repo_cond}
         ORDER BY assignee_rank, updated_null, updated_at ASC NULLS FIRST,
           tasks.id COLLATE \"C\" ASC LIMIT 1"
    );
    links::select_picked(&format!("{TASK}, brief"), &pick)
}

/// How many rows a read takes before it lets others go first.
const TURN: usize = 128;

/// Every row of `query`, each made by `read`. sqlx itself only stops to wait for Postgres, so
/// a read of many rows would hold up everybody else on the runtime (ADR 0089).
async fn read_all<'e, T>(
    query: Query<'e>,
    db: impl PgExecutor<'e>,
    read: fn(&PgRow) -> Result<T, sqlx::Error>,
) -> Result<Vec<T>, Error> {
    let mut rows = query.fetch(db);
    let mut all = Vec::new();
    while let Some(row) = poll_fn(|cx| rows.as_mut().poll_next(cx)).await {
        all.push(read(&row.map_err(backend)?).map_err(backend)?);
        if all.len() % TURN == 0 {
            yield_now().await;
        }
    }
    Ok(all)
}

fn repo_limit(row: &PgRow) -> Result<RepoLimit, sqlx::Error> {
    Ok(RepoLimit {
        repo: row.try_get(0)?,
        max_claims: row.try_get(1)?,
    })
}

fn link(row: &PgRow) -> Result<Link, sqlx::Error> {
    Ok(Link {
        task: row.try_get(0)?,
        blocker: row.try_get(1)?,
    })
}

fn task_end(row: &PgRow) -> Result<TaskEnd, sqlx::Error> {
    Ok(TaskEnd {
        task: row.try_get(0)?,
        version: row.try_get(1)?,
        state: row.try_get(2)?,
        owner: row.try_get(3)?,
        ended_at: row.try_get(4)?,
    })
}

fn decode_error(message: String) -> sqlx::Error {
    sqlx::Error::Decode(Box::new(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        message,
    )))
}

fn failure(row: &PgRow) -> Result<Failure, sqlx::Error> {
    let files: String = row.try_get(9)?;
    let files = json::decode_files(&files).map_err(decode_error)?;
    Ok(Failure {
        id: row.try_get(0)?,
        task: row.try_get(1)?,
        claim_version: row.try_get(2)?,
        kind: row.try_get(3)?,
        author: row.try_get(4)?,
        ts: row.try_get(5)?,
        start_commit: row.try_get(6)?,
        fingerprint: row.try_get(7)?,
        summary: row.try_get(8)?,
        files,
        parent: row.try_get(10)?,
    })
}

fn failure_event(row: &PgRow) -> Result<FailureEvent, sqlx::Error> {
    Ok(FailureEvent {
        id: row.try_get(0)?,
        failure: row.try_get(1)?,
        ts: row.try_get(2)?,
        what: row.try_get(3)?,
        author: row.try_get(4)?,
        result: row.try_get(5)?,
    })
}

fn lesson(row: &PgRow) -> Result<Lesson, sqlx::Error> {
    let paths: String = row.try_get(3)?;
    let paths = json::decode_paths(&paths).map_err(decode_error)?;
    Ok(Lesson {
        id: row.try_get(0)?,
        failure: row.try_get(1)?,
        repo: row.try_get(2)?,
        paths,
        text: row.try_get(4)?,
        test: row.try_get(8)?,
        state: row.try_get(5)?,
        times_shown: row.try_get(6)?,
        times_failed_after: row.try_get(7)?,
    })
}

fn repo(row: &PgRow) -> Result<Repo, sqlx::Error> {
    Ok(Repo {
        repo: row.try_get(0)?,
        limit: row.try_get(1)?,
        claimed: row.try_get(2)?,
    })
}

fn claims(row: &PgRow) -> Result<Claims, sqlx::Error> {
    Ok(Claims {
        limit: row.try_get(0)?,
        claimed: row.try_get(1)?,
        next_end: row.try_get(2)?,
    })
}

impl PgStore {
    /// A transaction that reads the whole board as it is at one moment.
    async fn begin_snapshot(&self) -> Result<Transaction<'static, Postgres>, Error> {
        // At a lower level each statement would see a moment of its own.
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .await
            .map_err(backend)?;
        schema::check_current(&STEPS, schema_number(&mut tx).await?)?;
        Ok(tx)
    }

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
            writers: Readers::new(),
        })
    }

    /// The database and where its server is, as in `database crew on localhost:5432`.
    /// It never says the user or the password.
    pub async fn location(&self) -> Result<String, Error> {
        let name: String = sqlx::query_scalar("SELECT current_database()::text")
            .fetch_one(&self.pool)
            .await
            .map_err(backend)?;
        let options = self.pool.connect_options();
        Ok(match options.get_socket() {
            Some(socket) => format!("database {name} on {}", socket.display()),
            None => format!(
                "database {name} on {}:{}",
                options.get_host(),
                options.get_port()
            ),
        })
    }

    /// See [`Db::count_board`](crate::Db::count_board).
    pub(crate) async fn count_board(&self, at_most: i64) -> Result<Option<(i64, i64)>, Error> {
        let mut conn = self.pool.acquire().await.map_err(backend)?;
        let mut counts = [None; 2];
        for (table, rows) in ["tasks", "notes"].into_iter().zip(&mut counts) {
            if table_exists(&mut conn, table).await? {
                let sql = format!("SELECT COUNT(*) FROM (SELECT 1 FROM {table} LIMIT $1) t");
                let query = sqlx::query_scalar(AssertSqlSafe(sql)).bind(at_most.max(0));
                *rows = Some(query.fetch_one(&mut *conn).await.map_err(backend)?);
            }
        }
        Ok(match counts {
            [None, None] => None,
            [tasks, notes] => Some((tasks.unwrap_or(0), notes.unwrap_or(0))),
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
    /// A newer version may have upgraded the database while no one had the lock, so a
    /// lock that was just taken is kept only if this build knows the schema number.
    async fn locked<'a>(
        &self,
        holder: &'a mut Option<PgConnection>,
    ) -> Result<&'a mut PgConnection, Error> {
        if let Some(mut conn) = holder.take()
            && matches!(timeout(PING_WAIT, conn.ping()).await, Ok(Ok(())))
        {
            return Ok(holder.insert(conn));
        }
        let (conn, number) = self.take_lock().await?;
        schema::missing(&STEPS, number)?;
        Ok(holder.insert(conn))
    }

    /// Takes the lock and reads the schema number, both within [`LOCK_WAIT`].
    async fn take_lock(&self) -> Result<(PgConnection, i64), Error> {
        let mut reason = "cannot lock the database: no answer from Postgres".to_owned();
        let asking = timeout(LOCK_WAIT, async {
            let mut conn = loop {
                match self.try_lock().await {
                    Ok(Some(conn)) => break conn,
                    Ok(None) => reason = IN_USE.into(),
                    Err(e) => reason = format!("cannot lock the database: {e}"),
                }
                sleep(LOCK_RETRY).await;
            };
            reason = "cannot read the schema number: no answer from Postgres".into();
            let number = schema_number(&mut conn).await?;
            Ok((conn, number))
        })
        .await;
        asking.map_err(|_| Error::NotHeld(reason))?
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

    pub(crate) async fn upgrade(&self, steps: &[Step]) -> Result<(), Error> {
        if self.holding.load(Ordering::SeqCst) {
            let mut holder = self.holder.lock().await;
            upgrade(self.locked(&mut holder).await?, steps).await
        } else {
            let mut conn = self.pool.acquire().await.map_err(backend)?;
            upgrade(&mut conn, steps).await
        }
    }

    /// Also for a database that has the number already: an index is no step (ADR 0151).
    async fn add_indexes(&self) -> Result<(), Error> {
        if self.holding.load(Ordering::SeqCst) {
            let mut holder = self.holder.lock().await;
            add_indexes(self.locked(&mut holder).await?).await
        } else {
            let mut conn = self.pool.acquire().await.map_err(backend)?;
            add_indexes(&mut conn).await
        }
    }

    async fn like(&self, pattern: &str) -> Result<Vec<Note>, Error> {
        let sql = numbered_placeholders(&format!(
            "SELECT {NOTE} FROM notes
             WHERE lower(body) LIKE lower(?) ESCAPE '\\' ORDER BY ts, id"
        ));
        let query = sqlx::query(AssertSqlSafe(sql)).bind(pattern);
        read_all(query, &self.pool, note).await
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

    /// `run` for the statement of a claim of the task `id`.
    async fn run_claim(
        &self,
        id: &str,
        sql: &str,
        bind: impl FnOnce(Query<'_>) -> Query<'_>,
    ) -> Result<u64, Error> {
        let sql = numbered_placeholders(sql);
        let query = bind(sqlx::query(AssertSqlSafe(sql)));
        if self.holding.load(Ordering::SeqCst) {
            let mut holder = self.holder.lock().await;
            claim(self.locked(&mut holder).await?, id, query).await
        } else {
            let mut conn = self.pool.acquire().await.map_err(backend)?;
            claim(&mut conn, id, query).await
        }
    }

    /// The first ready task for `owner`, with its brief and blockers, in one read.
    async fn pick_next_task(
        &self,
        owner: &str,
        filter: &NextFilter,
        now: i64,
    ) -> Result<Option<Task>, Error> {
        let sql = numbered_placeholders(&next_pick_sql(filter.repo.as_deref()));
        let mut query = sqlx::query(AssertSqlSafe(sql))
            .bind(now)
            .bind(owner)
            .bind(owner)
            .bind(now);
        if let Some(repo) = &filter.repo {
            query = query.bind(repo);
        }
        let rows = read_all(query, &self.pool, task).await?;
        Ok(links::gather(rows).into_iter().next())
    }

    /// The answer to a claim or takeover that changed nothing. `free` is the task if it
    /// could be had at the version the caller named. It was read after the claim, so the
    /// reason can be a moment newer.
    async fn lost(&self, free: Option<Task>, owner: &str, now: i64) -> Result<bool, Error> {
        let Some(task) = free else { return Ok(false) };
        crate::check_is_for(&task, owner)?;
        links::check_ready(&task)?;
        let Some(repo) = &task.repo else {
            return Ok(false);
        };
        let row = sqlx::query(
            "SELECT (SELECT max_claims FROM repo_limits WHERE repo = $1), COUNT(*),
             MIN(lease_until) FROM tasks
             WHERE repo = $1 AND state = 'claimed' AND state NOT IN ('done', 'failed', 'cancelled')
             AND (lease_until IS NULL OR lease_until > $2)",
        )
        .bind(repo)
        .bind(now)
        .fetch_one(&self.pool)
        .await
        .map_err(backend)?;
        crate::check_room(repo, &claims(&row).map_err(backend)?)?;
        Ok(false)
    }

    /// Refuses the id of a new task that is still in a link.
    async fn check_none_left(&self, id: &str) -> Result<(), Error> {
        let sql = "SELECT task, blocker FROM task_blockers WHERE task = $1 OR blocker = $1
             ORDER BY task COLLATE \"C\", blocker COLLATE \"C\"";
        let left = sqlx::query(sql).bind(id).fetch_all(&self.pool).await;
        let left = left.map_err(backend)?;
        let left = left.iter().map(link).collect::<Result<Vec<_>, _>>();
        links::check_none_left(id, &left.map_err(backend)?)
    }
}

/// Adds the task with its links and gives its `new_repo`. `None` if the id has a task or is
/// in a link.
async fn create(conn: &mut PgConnection, new: &NewTask, now: i64) -> Result<Option<bool>, Error> {
    if new.blocked_by.is_empty() {
        return insert_new(conn, new, now).await;
    }
    let mut tx = conn.begin_with(BEGIN_WRITE).await.map_err(backend)?;
    let made = insert_linked(&mut tx, new, now).await;
    end(tx, made).await
}

/// `create` without the links.
async fn insert_new(
    conn: &mut PgConnection,
    new: &NewTask,
    now: i64,
) -> Result<Option<bool>, Error> {
    let sql = format!(
        "INSERT INTO tasks (id, title, state, owner, version, repo, assignee,
         created_by, created_at, updated_at, brief)
         SELECT $1, $2, 'open', NULL, 0, $3, $4, $5, $6, $6, $7 WHERE {NOT_IN_A_LINK}
         ON CONFLICT (id) DO NOTHING RETURNING {NEW_REPO}"
    );
    sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(&new.id)
        .bind(&new.title)
        .bind(&new.repo)
        .bind(&new.assignee)
        .bind(&new.created_by)
        .bind(now)
        .bind(&new.brief)
        .fetch_optional(conn)
        .await
        .map_err(busy_or_backend)
}

/// `insert_new` with the links. The caller rolls back if a blocker does not exist.
async fn insert_linked(
    tx: &mut PgConnection,
    new: &NewTask,
    now: i64,
) -> Result<Option<bool>, Error> {
    let made = insert_new(tx, new, now).await?;
    if made.is_some() {
        let there: Vec<String> = sqlx::query_scalar(
            "INSERT INTO task_blockers (task, blocker)
             SELECT $1, id FROM tasks WHERE id = ANY($2) RETURNING blocker",
        )
        .bind(&new.id)
        .bind(&new.blocked_by)
        .fetch_all(tx)
        .await
        .map_err(busy_or_backend)?;
        if let Some(gone) = new.blocked_by.iter().find(|b| !there.contains(b)) {
            return Err(crate::no_such_task(gone));
        }
    }
    Ok(made)
}

/// Writes the failure in the transaction that changes its task. If the id is taken, as by a
/// task that was deleted by hand and made again, it gets a number.
async fn record(tx: &mut PgConnection, failure: Option<Failure>) -> Result<(), Error> {
    let Some(mut f) = failure else { return Ok(()) };
    let sql = format!(
        "INSERT INTO failures ({FAILURE})
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
         ON CONFLICT (id) DO NOTHING"
    );
    let files = json::encode_files(&f.files);
    let id = f.id.clone();
    let mut n = 1;
    loop {
        let done = sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(&f.id)
            .bind(&f.task)
            .bind(f.claim_version)
            .bind(&f.kind)
            .bind(&f.author)
            .bind(f.ts)
            .bind(&f.start_commit)
            .bind(&f.fingerprint)
            .bind(&f.summary)
            .bind(&files)
            .bind(&f.parent)
            .execute(&mut *tx)
            .await
            .map_err(busy_or_backend)?;
        if done.rows_affected() == 1 {
            return Ok(());
        }
        n += 1;
        f.id = format!("{id}-{n}");
    }
}

/// The owner of the claim at `version`. `None` if the task has no such claim. The task is
/// locked whatever its version is, so that no claim can begin before the caller's change.
async fn claim_owner(
    tx: &mut PgConnection,
    id: &str,
    version: i64,
) -> Result<Option<String>, Error> {
    let owner: Option<Option<String>> = sqlx::query_scalar(
        "SELECT CASE WHEN version = $2 AND state = 'claimed' THEN COALESCE(owner, '') END
         FROM tasks WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .bind(version)
    .fetch_optional(tx)
    .await
    .map_err(busy_or_backend)?;
    Ok(owner.flatten())
}

/// Finishes a claim as `failed`, with its record.
async fn fail(
    conn: &mut PgConnection,
    id: &str,
    owner: &str,
    version: i64,
    now: i64,
) -> Result<bool, Error> {
    let mut tx = conn.begin_with(BEGIN_WRITE).await.map_err(backend)?;
    let done = fail_in(&mut tx, id, owner, version, now).await;
    end(tx, done).await
}

async fn fail_in(
    tx: &mut PgConnection,
    id: &str,
    owner: &str,
    version: i64,
    now: i64,
) -> Result<bool, Error> {
    let changed = sqlx::query(
        "UPDATE tasks SET state = 'failed', lease_until = NULL, updated_at = $4
         WHERE id = $1 AND owner = $2 AND version = $3 AND state = 'claimed'
         AND (lease_until IS NULL OR lease_until > $4)",
    )
    .bind(id)
    .bind(owner)
    .bind(version)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(busy_or_backend)?;
    if changed.rows_affected() != 1 {
        return Ok(false);
    }
    record(tx, failures::failed(id, version, owner, now)).await?;
    Ok(true)
}

/// Takes over an expired claim. The failure of the claim that ran out is written in the
/// same transaction.
async fn reclaim(
    conn: &mut PgConnection,
    id: &str,
    owner: &str,
    version: i64,
    now: i64,
    until: i64,
) -> Result<bool, Error> {
    let mut tx = conn.begin_with(BEGIN_WRITE).await.map_err(backend)?;
    let done = reclaim_in(&mut tx, id, owner, version, now, until).await;
    end(tx, done).await
}

async fn reclaim_in(
    tx: &mut PgConnection,
    id: &str,
    owner: &str,
    version: i64,
    now: i64,
    until: i64,
) -> Result<bool, Error> {
    let there = sqlx::query(LOCK_LIMIT)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(busy_or_backend)?;
    if there.is_none() {
        return Ok(false);
    }
    // After the limit, as in `claim_in`, so that the two cannot deadlock.
    let old = claim_owner(tx, id, version).await?;
    let sql = numbered_placeholders(&format!(
        "UPDATE tasks SET owner = ?, version = version + 1, lease_until = ?,
         updated_at = ?
         WHERE id = ? AND version = ? AND state = 'claimed'
         AND lease_until IS NOT NULL AND lease_until <= ?
         AND {FOR_OWNER} AND NOT {} AND {HAS_ROOM}",
        links::waits("tasks")
    ));
    let changed = sqlx::query(AssertSqlSafe(sql))
        .bind(owner)
        .bind(until)
        .bind(now)
        .bind(id)
        .bind(version)
        .bind(now)
        .bind(owner)
        .bind(owner)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(busy_or_backend)?;
    if changed.rows_affected() != 1 {
        return Ok(false);
    }
    if let Some(old) = old {
        record(tx, failures::lapsed(id, version, &old, now)).await?;
    }
    Ok(true)
}

/// Assigns an open task or an ended claim. An ended claim that is taken over writes its
/// failure in the same transaction.
async fn assign(
    conn: &mut PgConnection,
    id: &str,
    assignee: Option<&str>,
    expected_version: i64,
    now: i64,
) -> Result<bool, Error> {
    let mut tx = conn.begin_with(BEGIN_WRITE).await.map_err(backend)?;
    let done = assign_in(&mut tx, id, assignee, expected_version, now).await;
    end(tx, done).await
}

async fn assign_in(
    tx: &mut PgConnection,
    id: &str,
    assignee: Option<&str>,
    expected_version: i64,
    now: i64,
) -> Result<bool, Error> {
    let old = claim_owner(tx, id, expected_version).await?;
    let changed = sqlx::query(
        "UPDATE tasks SET assignee = $1, state = 'open', owner = NULL,
         version = version + 1, lease_until = NULL, updated_at = $4
         WHERE id = $2 AND version = $3 AND (state = 'open' OR (state = 'claimed'
         AND lease_until IS NOT NULL AND lease_until <= $4))",
    )
    .bind(assignee)
    .bind(id)
    .bind(expected_version)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(busy_or_backend)?;
    if changed.rows_affected() != 1 {
        return Ok(false);
    }
    if let Some(old) = old {
        record(tx, failures::lapsed(id, expected_version, &old, now)).await?;
    }
    Ok(true)
}

/// Cancels an open task or an ended claim. An ended claim that is taken over writes its
/// failure in the same transaction.
async fn cancel(
    conn: &mut PgConnection,
    id: &str,
    expected_version: i64,
    now: i64,
) -> Result<bool, Error> {
    let mut tx = conn.begin_with(BEGIN_WRITE).await.map_err(backend)?;
    let done = cancel_in(&mut tx, id, expected_version, now).await;
    end(tx, done).await
}

async fn cancel_in(
    tx: &mut PgConnection,
    id: &str,
    expected_version: i64,
    now: i64,
) -> Result<bool, Error> {
    let old = claim_owner(tx, id, expected_version).await?;
    let changed = sqlx::query(
        "UPDATE tasks SET state = 'cancelled', owner = NULL, version = version + 1,
         lease_until = NULL, updated_at = $3
         WHERE id = $1 AND version = $2 AND (state = 'open' OR (state = 'claimed'
         AND lease_until IS NOT NULL AND lease_until <= $3))",
    )
    .bind(id)
    .bind(expected_version)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(busy_or_backend)?;
    if changed.rows_affected() != 1 {
        return Ok(false);
    }
    if let Some(old) = old {
        record(tx, failures::lapsed(id, expected_version, &old, now)).await?;
    }
    Ok(true)
}

/// Writes how the task had ended and then reopens it. It locks the row first, so that of two
/// calls the second sees what the first did. `tasks` comes before `task_ends`, as in an
/// upgrade. A record with the same key can only be one that a task left whose row was
/// deleted by hand.
async fn reopen(conn: &mut PgConnection, id: &str, version: i64, now: i64) -> Result<bool, Error> {
    let mut tx = conn.begin_with(BEGIN_WRITE).await.map_err(backend)?;
    let done = reopen_in(&mut tx, id, version, now).await;
    end(tx, done).await
}

async fn reopen_in(tx: &mut PgConnection, id: &str, version: i64, now: i64) -> Result<bool, Error> {
    let there = sqlx::query(
        "SELECT 1 FROM tasks WHERE id = $1 AND version = $2
         AND state IN ('failed', 'cancelled') FOR UPDATE",
    )
    .bind(id)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(busy_or_backend)?;
    if there.is_none() {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO task_ends (task, version, state, owner, ended_at)
         SELECT id, version, state, owner, updated_at FROM tasks WHERE id = $1
         ON CONFLICT (task, version) DO UPDATE SET state = excluded.state,
         owner = excluded.owner, ended_at = excluded.ended_at",
    )
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(busy_or_backend)?;
    sqlx::query(
        "UPDATE tasks SET state = 'open', owner = NULL, version = version + 1,
         lease_until = NULL, updated_at = $2 WHERE id = $1",
    )
    .bind(id)
    .bind(now)
    .execute(tx)
    .await
    .map_err(busy_or_backend)?;
    Ok(true)
}

/// Runs the statement of a claim. In a repo with a limit it first waits for every other
/// claim there: two at once would not see each other, and each could take the last place.
async fn claim(conn: &mut PgConnection, id: &str, query: Query<'_>) -> Result<u64, Error> {
    let mut tx = conn.begin_with(BEGIN_WRITE).await.map_err(backend)?;
    let changed = claim_in(&mut tx, id, query).await;
    end(tx, changed).await
}

async fn claim_in(tx: &mut PgConnection, id: &str, query: Query<'_>) -> Result<u64, Error> {
    let there = sqlx::query(LOCK_LIMIT)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(busy_or_backend)?;
    // The statement could see a task that is made only now, and would claim it with no lock.
    if there.is_none() {
        return Ok(0);
    }
    let done = query.execute(tx).await.map_err(busy_or_backend)?;
    Ok(done.rows_affected())
}

/// Commits the transaction, or rolls it back if its work failed. One that is only dropped
/// stays open until the next use of its connection. Postgres can end that connection by
/// then, and with it the lock of [`PgStore::hold`].
async fn end<T>(tx: Transaction<'_, Postgres>, work: Result<T, Error>) -> Result<T, Error> {
    if work.is_ok() {
        tx.commit().await.map_err(backend)?;
    } else {
        // The caller needs the first error, not this one.
        let _ = tx.rollback().await;
    }
    work
}

fn lock_timed_out(e: &sqlx::Error) -> bool {
    let code = e.as_database_error().and_then(|e| e.code());
    code.is_some_and(|code| code == LOCK_NOT_AVAILABLE)
}

fn busy_or_backend(e: sqlx::Error) -> Error {
    if lock_timed_out(&e) {
        Error::Busy { attempts: 1 }
    } else {
        backend(e)
    }
}

async fn table_exists(conn: &mut PgConnection, table: &str) -> Result<bool, Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_tables
         WHERE schemaname = current_schema() AND tablename = $1)",
    )
    .bind(table)
    .fetch_one(conn)
    .await
    .map_err(backend)
}

/// The number in the schema this store uses, never one from further down the search path.
async fn schema_number(conn: &mut PgConnection) -> Result<i64, Error> {
    if !table_exists(conn, "schema_version").await? {
        return Ok(0);
    }
    let number = sqlx::query_scalar("SELECT version FROM schema_version WHERE id = 1")
        .fetch_optional(conn)
        .await
        .map_err(backend)?;
    Ok(number.unwrap_or(0))
}

async fn upgrade(conn: &mut PgConnection, steps: &[Step]) -> Result<(), Error> {
    if schema::missing(steps, schema_number(conn).await?)?.is_empty() {
        return Ok(());
    }
    let mut tx = begin_locked(conn).await?;
    let done = upgrade_in(&mut tx, steps).await;
    end(tx, done).await
}

/// The index finds the last note of each task. It has only the starts of the two ids, so
/// the order names the start and then the whole id, which is the same order.
fn last_notes_sql() -> String {
    format!(
        "SELECT n.id, n.ts, left(n.author, {NOTE_START_CHARS}), left(n.kind, {NOTE_START_CHARS}),
         n.task, n.received_at, left(n.body, {NOTE_START_CHARS}), octet_length(n.body)::bigint
         FROM tasks t
         CROSS JOIN LATERAL (
             SELECT l.id, l.ts, l.author, l.kind, l.task, l.received_at, l.body
             FROM notes l
             WHERE left(l.task, 256) = left(t.id, 256) AND l.task = t.id
             ORDER BY l.ts DESC, left(l.id, 256) COLLATE \"C\" DESC, l.id COLLATE \"C\" DESC
             LIMIT 1
         ) n
         ORDER BY n.ts DESC, n.id COLLATE \"C\" DESC"
    )
}

async fn add_indexes(conn: &mut PgConnection) -> Result<(), Error> {
    // An entry has room for two ids of 1,024 bytes, but the id of an old task or note can be
    // longer, so it has only the start of each.
    let last_note = "left(task, 256), ts DESC, left(id, 256) COLLATE \"C\" DESC";
    for (table, name, sql) in indexes(last_note) {
        if !table_exists(conn, table).await? {
            continue;
        }
        let there: Option<i32> = sqlx::query_scalar(
            "SELECT 1 FROM pg_indexes
             WHERE schemaname = current_schema() AND indexname = $1",
        )
        .bind(name)
        .fetch_optional(&mut *conn)
        .await
        .map_err(backend)?;
        if there.is_some() {
            continue;
        }
        let mut tx = begin_locked(conn).await?;
        let done = execute(&mut tx, sql).await;
        end(tx, done).await?;
    }
    Ok(())
}

async fn upgrade_in(tx: &mut PgConnection, steps: &[Step]) -> Result<(), Error> {
    let missing = schema::missing(steps, schema_number(tx).await?)?;
    if missing.is_empty() {
        return Ok(());
    }
    for sql in SCHEMA {
        execute(tx, sql.into()).await?;
    }
    for step in missing {
        for &sql in *step {
            execute(tx, sql.into()).await?;
        }
    }
    execute(tx, schema::write_number(steps)).await
}

/// Begins a transaction that has the lock of [`PgStore::hold`] until it ends.
async fn begin_locked(conn: &mut PgConnection) -> Result<Transaction<'_, Postgres>, Error> {
    // At a stricter level a read after the wait could show what was there before it.
    let mut tx = conn
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await
        .map_err(backend)?;
    execute(
        &mut tx,
        format!("SET LOCAL lock_timeout = '{}s'", LOCK_WAIT.as_secs()),
    )
    .await?;
    sqlx::query(
        "SELECT pg_advisory_xact_lock($1, (
           SELECT oid::int4 FROM pg_namespace WHERE nspname = current_schema()))",
    )
    .bind(LOCK_CLASS)
    .execute(&mut *tx)
    .await
    .map_err(|e| {
        if lock_timed_out(&e) {
            Error::NotHeld(IN_USE.into())
        } else {
            backend(e)
        }
    })?;
    Ok(tx)
}

/// The number of rows in `table`, 0 if it does not exist.
async fn count(conn: &mut PgConnection, table: &str) -> Result<i64, Error> {
    if !table_exists(conn, table).await? {
        return Ok(0);
    }
    sqlx::query_scalar(AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
        .fetch_one(conn)
        .await
        .map_err(backend)
}

async fn check_empty(conn: &mut PgConnection) -> Result<(), Error> {
    let (tasks, notes) = (count(conn, "tasks").await?, count(conn, "notes").await?);
    let limits = count(conn, "repo_limits").await?;
    let links = count(conn, "task_blockers").await?;
    let ends = count(conn, "task_ends").await?;
    let failures = count(conn, "failures").await?;
    let events = count(conn, "failure_events").await?;
    let lessons = count(conn, "lessons").await?;
    crate::check_empty([tasks, notes, limits, links, ends, failures, events, lessons])
}

async fn restore(conn: &mut PgConnection, board: &Snapshot) -> Result<(), Error> {
    // Before the upgrade, so that a database with rows is not upgraded either.
    check_empty(conn).await?;
    upgrade(conn, &STEPS).await?;
    let mut tx = begin_locked(conn).await?;
    let done = restore_in(&mut tx, board).await;
    end(tx, done).await
}

async fn restore_in(tx: &mut PgConnection, board: &Snapshot) -> Result<(), Error> {
    check_empty(tx).await?;
    write_board(tx, board).await?;
    if read_board(tx).await? != *board {
        return Err(crate::not_as_written());
    }
    Ok(())
}

/// What reads the links, in the order of a board.
const LINKS: &str = "SELECT task, blocker FROM task_blockers
    ORDER BY task COLLATE \"C\", blocker COLLATE \"C\"";

/// What reads every table but `tasks` and `task_blockers`, in the order of a board.
/// "C" is the order of the bytes, as on Turso, whatever the database's locale is.
fn other_rows() -> [String; 6] {
    [
        format!("SELECT {NOTE} FROM notes ORDER BY ts, id COLLATE \"C\""),
        "SELECT repo, max_claims FROM repo_limits ORDER BY repo COLLATE \"C\"".into(),
        "SELECT task, version, state, owner, ended_at FROM task_ends
         ORDER BY task COLLATE \"C\", version"
            .into(),
        format!("SELECT {FAILURE} FROM failures ORDER BY id COLLATE \"C\""),
        format!(
            "SELECT {FAILURE_EVENT} FROM failure_events
             ORDER BY failure COLLATE \"C\", ts, what COLLATE \"C\", author COLLATE \"C\",
             result COLLATE \"C\", id COLLATE \"C\""
        ),
        format!("SELECT {LESSON} FROM lessons ORDER BY id COLLATE \"C\""),
    ]
}

async fn read_board(conn: &mut PgConnection) -> Result<Snapshot, Error> {
    let tasks = format!("SELECT {TASK}, brief FROM tasks ORDER BY id COLLATE \"C\"");
    let tasks = read_all(sqlx::query(AssertSqlSafe(tasks)), &mut *conn, stored_task).await?;
    let [notes, limits, ends, failures, events, lessons] =
        other_rows().map(|sql| sqlx::query(AssertSqlSafe(sql)));
    Ok(Snapshot {
        tasks,
        notes: read_all(notes, &mut *conn, note).await?,
        repo_limits: read_all(limits, &mut *conn, repo_limit).await?,
        links: read_all(sqlx::query(LINKS), &mut *conn, link).await?,
        task_ends: read_all(ends, &mut *conn, task_end).await?,
        failures: read_all(failures, &mut *conn, failure).await?,
        failure_events: read_all(events, &mut *conn, failure_event).await?,
        lessons: read_all(lessons, &mut *conn, lesson).await?,
    })
}

/// What gets the rows of a board as they are read, a few at a time.
trait Take: Send {
    fn take(&mut self, rows: Vec<SnapshotRow>) -> impl Future<Output = Result<(), Error>> + Send;
}

/// Compares the rows with those of a restore.
impl Take for Restored<'_> {
    async fn take(&mut self, rows: Vec<SnapshotRow>) -> Result<(), Error> {
        rows.iter().try_for_each(|row| self.expect(Some(row)))
    }
}

/// Gives the rows to a function on a thread where it may block, or here if the system gives
/// no thread. `take` is `None` only while it runs.
struct Aside<F> {
    take: Option<F>,
    threads: Arc<Readers>,
}

impl<F> Take for Aside<F>
where
    F: FnMut(SnapshotRow) -> Result<(), Error> + Send + 'static,
{
    async fn take(&mut self, rows: Vec<SnapshotRow>) -> Result<(), Error> {
        let stopped = || Error::Backend("a read of the board was stopped".into());
        let mut take = self.take.take().ok_or_else(stopped)?;
        let (answer, answered) = oneshot::channel();
        self.threads.run(Box::new(move || {
            let done = rows.into_iter().try_for_each(&mut take);
            drop(answer.send((take, done)));
        }));
        let (take, done) = answered.await.map_err(|_| stopped())?;
        self.take = Some(take);
        done
    }
}

/// How many rows are given on at once. A note can be as long as a request, so fewer than
/// [`TURN`].
const GIVEN: usize = 16;

type ReadRow = fn(&PgRow) -> Result<SnapshotRow, sqlx::Error>;

/// Gives `out` every row of the board in turn, until it gives an error.
async fn each_row(conn: &mut PgConnection, out: &mut impl Take) -> Result<(), Error> {
    let mut some = Vec::with_capacity(GIVEN);
    // Apart from the tasks: a join would read and sort a brief once for each blocker.
    let links = read_all(sqlx::query(LINKS), &mut *conn, link).await?;
    let mut blockers = links::by_task(links);
    let sql = format!("SELECT {TASK}, brief FROM tasks ORDER BY id COLLATE \"C\"");
    let mut rows = sqlx::query(AssertSqlSafe(sql)).fetch(&mut *conn);
    while let Some(row) = poll_fn(|cx| rows.as_mut().poll_next(cx)).await {
        let task = stored_task(&row.map_err(backend)?).map_err(backend)?;
        let blocked_by = blockers.remove(&task.id).unwrap_or_default();
        some.push(SnapshotRow::Task { task, blocked_by });
        if some.len() == GIVEN {
            out.take(std::mem::take(&mut some)).await?;
            yield_now().await;
        }
    }
    drop(rows);
    let read: [ReadRow; 6] = [
        |r| note(r).map(SnapshotRow::Note),
        |r| repo_limit(r).map(SnapshotRow::RepoLimit),
        |r| task_end(r).map(SnapshotRow::TaskEnd),
        |r| failure(r).map(SnapshotRow::Failure),
        |r| failure_event(r).map(SnapshotRow::FailureEvent),
        |r| lesson(r).map(SnapshotRow::Lesson),
    ];
    for (sql, read) in other_rows().into_iter().zip(read) {
        let mut rows = sqlx::query(AssertSqlSafe(sql)).fetch(&mut *conn);
        while let Some(row) = poll_fn(|cx| rows.as_mut().poll_next(cx)).await {
            some.push(read(&row.map_err(backend)?).map_err(backend)?);
            if some.len() >= GIVEN {
                out.take(std::mem::take(&mut some)).await?;
                yield_now().await;
            }
        }
    }
    out.take(some).await
}

async fn restore_rows(conn: &mut PgConnection, rows: &mut Restored<'_>) -> Result<(), Error> {
    // Before the upgrade, so that a database with rows is not upgraded either.
    check_empty(conn).await?;
    upgrade(conn, &STEPS).await?;
    let mut tx = begin_locked(conn).await?;
    let done = restore_rows_in(&mut tx, rows).await;
    end(tx, done).await
}

async fn restore_rows_in(tx: &mut PgConnection, rows: &mut Restored<'_>) -> Result<(), Error> {
    check_empty(tx).await?;
    rows.rewind()?;
    while let Some(row) = rows.next()? {
        write_row(tx, &row).await?;
    }
    rows.rewind()?;
    each_row(tx, rows).await?;
    rows.expect(None)
}

async fn write_board(conn: &mut PgConnection, board: &Snapshot) -> Result<(), Error> {
    for t in &board.tasks {
        write_task(conn, t).await?;
    }
    for n in &board.notes {
        write_note(conn, n).await?;
    }
    for l in &board.repo_limits {
        write_repo_limit(conn, l).await?;
    }
    for l in &board.links {
        write_link(conn, &l.task, &l.blocker).await?;
    }
    for e in &board.task_ends {
        write_task_end(conn, e).await?;
    }
    for f in &board.failures {
        write_failure(conn, f).await?;
    }
    for e in &board.failure_events {
        write_failure_event(conn, e).await?;
    }
    for l in &board.lessons {
        write_lesson(conn, l).await?;
    }
    Ok(())
}

async fn write_row(conn: &mut PgConnection, row: &SnapshotRow) -> Result<(), Error> {
    match row {
        SnapshotRow::Task { task, blocked_by } => {
            write_task(conn, task).await?;
            for blocker in blocked_by {
                write_link(conn, &task.id, blocker).await?;
            }
            Ok(())
        }
        SnapshotRow::Note(n) => write_note(conn, n).await,
        SnapshotRow::RepoLimit(l) => write_repo_limit(conn, l).await,
        SnapshotRow::TaskEnd(e) => write_task_end(conn, e).await,
        SnapshotRow::Failure(f) => write_failure(conn, f).await,
        SnapshotRow::FailureEvent(e) => write_failure_event(conn, e).await,
        SnapshotRow::Lesson(l) => write_lesson(conn, l).await,
    }
}

async fn write_task(conn: &mut PgConnection, t: &Task) -> Result<(), Error> {
    let insert = format!(
        "INSERT INTO tasks ({TASK}, brief)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)"
    );
    let query = sqlx::query(AssertSqlSafe(insert))
        .bind(&t.id)
        .bind(&t.title)
        .bind(&t.state)
        .bind(&t.owner)
        .bind(t.version)
        .bind(t.lease_until)
        .bind(&t.repo)
        .bind(&t.assignee)
        .bind(&t.created_by)
        .bind(t.created_at)
        .bind(t.updated_at)
        .bind(&t.brief);
    write(conn, query, "task", &t.id).await
}

async fn write_note(conn: &mut PgConnection, n: &Note) -> Result<(), Error> {
    let insert = format!("INSERT INTO notes ({NOTE}) VALUES ($1, $2, $3, $4, $5, $6, $7)");
    let query = sqlx::query(AssertSqlSafe(insert))
        .bind(&n.id)
        .bind(n.ts)
        .bind(&n.author)
        .bind(&n.kind)
        .bind(&n.body)
        .bind(&n.task)
        .bind(n.received_at);
    write(conn, query, "note", &n.id).await
}

async fn write_repo_limit(conn: &mut PgConnection, l: &RepoLimit) -> Result<(), Error> {
    let query = sqlx::query("INSERT INTO repo_limits (repo, max_claims) VALUES ($1, $2)")
        .bind(&l.repo)
        .bind(l.max_claims);
    write(conn, query, "repo limit", &l.repo).await
}

async fn write_link(conn: &mut PgConnection, task: &str, blocker: &str) -> Result<(), Error> {
    let query = sqlx::query("INSERT INTO task_blockers (task, blocker) VALUES ($1, $2)")
        .bind(task)
        .bind(blocker);
    write(conn, query, "task link", task).await
}

async fn write_task_end(conn: &mut PgConnection, e: &TaskEnd) -> Result<(), Error> {
    let query = sqlx::query(
        "INSERT INTO task_ends (task, version, state, owner, ended_at)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(&e.task)
    .bind(e.version)
    .bind(&e.state)
    .bind(&e.owner)
    .bind(e.ended_at);
    write(conn, query, "task end", &e.task).await
}

async fn write_failure(conn: &mut PgConnection, f: &Failure) -> Result<(), Error> {
    let insert = format!(
        "INSERT INTO failures ({FAILURE})
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"
    );
    let query = sqlx::query(AssertSqlSafe(insert))
        .bind(&f.id)
        .bind(&f.task)
        .bind(f.claim_version)
        .bind(&f.kind)
        .bind(&f.author)
        .bind(f.ts)
        .bind(&f.start_commit)
        .bind(&f.fingerprint)
        .bind(&f.summary)
        .bind(json::encode_files(&f.files))
        .bind(&f.parent);
    write(conn, query, "failure", &f.id).await
}

async fn write_failure_event(conn: &mut PgConnection, e: &FailureEvent) -> Result<(), Error> {
    let insert =
        format!("INSERT INTO failure_events ({FAILURE_EVENT}) VALUES ($1, $2, $3, $4, $5, $6)");
    let query = sqlx::query(AssertSqlSafe(insert))
        .bind(&e.id)
        .bind(&e.failure)
        .bind(e.ts)
        .bind(&e.what)
        .bind(&e.author)
        .bind(&e.result);
    write(conn, query, "failure event", &e.id).await
}

async fn write_lesson(conn: &mut PgConnection, l: &Lesson) -> Result<(), Error> {
    let insert =
        format!("INSERT INTO lessons ({LESSON}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)");
    let query = sqlx::query(AssertSqlSafe(insert))
        .bind(&l.id)
        .bind(&l.failure)
        .bind(&l.repo)
        .bind(json::encode_paths(&l.paths))
        .bind(&l.text)
        .bind(&l.state)
        .bind(l.times_shown)
        .bind(l.times_failed_after)
        .bind(&l.test);
    write(conn, query, "lesson", &l.id).await
}

/// Runs the insert of one row of a board.
async fn write(
    conn: &mut PgConnection,
    insert: Query<'_>,
    what: &str,
    id: &str,
) -> Result<(), Error> {
    let done = insert.execute(conn).await;
    done.map(drop).map_err(|e| refused_row(what, id, &e))
}

/// Names the row that could not be written. Until ADR 0060 Turso took text and ids that
/// Postgres cannot store; those are a refusal, since the board has to change first.
fn refused_row(what: &str, id: &str, e: &sqlx::Error) -> Error {
    let message = format!("{what} {id:?} cannot be stored: {e}");
    match e.as_database_error().and_then(|e| e.code()) {
        Some(code) if code == CHARACTER_NOT_IN_REPERTOIRE || code == PROGRAM_LIMIT_EXCEEDED => {
            crate::invalid(message)
        }
        _ => Error::Backend(message),
    }
}

async fn execute(conn: &mut PgConnection, sql: String) -> Result<(), Error> {
    sqlx::query(AssertSqlSafe(sql))
        .execute(conn)
        .await
        .map(drop)
        .map_err(backend)
}

type Query<'q> = sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>;

impl Store for PgStore {
    async fn migrate(&self) -> Result<(), Error> {
        self.upgrade(&STEPS).await?;
        self.add_indexes().await
    }

    async fn insert_note(&self, n: &Note, now: i64) -> Result<(), Error> {
        crate::check_note(n)?;
        self.run(
            "INSERT INTO notes (id, ts, author, kind, body, received_at)
             VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT (id) DO NOTHING",
            |q| {
                q.bind(&n.id)
                    .bind(n.ts)
                    .bind(&n.author)
                    .bind(&n.kind)
                    .bind(&n.body)
                    .bind(now)
            },
        )
        .await
        .map(drop)
    }

    async fn get_note(&self, id: &str) -> Result<Option<Note>, Error> {
        let sql = numbered_placeholders(&format!("SELECT {NOTE} FROM notes WHERE id = ?"));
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

    async fn insert_task(&self, id: &str, title: &str, now: i64) -> Result<(), Error> {
        crate::check_task(id, title)?;
        // If there is such a task, the insert goes ahead and gives the error for that.
        let sql = format!(
            "INSERT INTO tasks (id, title, state, owner, version, created_at, updated_at)
             SELECT $1, $2, 'open', NULL, 0, $3, $3
             WHERE {NOT_IN_A_LINK} OR EXISTS (SELECT 1 FROM tasks WHERE id = $1)"
        );
        if self.run(&sql, |q| q.bind(id).bind(title).bind(now)).await? == 1 {
            return Ok(());
        }
        self.check_none_left(id).await?;
        Err(crate::deleted_meanwhile())
    }

    async fn create_task(&self, new: &NewTask, now: i64) -> Result<Created, Error> {
        crate::check_new_task(new)?;
        let made = if self.holding.load(Ordering::SeqCst) {
            let mut holder = self.holder.lock().await;
            create(self.locked(&mut holder).await?, new, now).await?
        } else {
            let mut conn = self.pool.acquire().await.map_err(backend)?;
            create(&mut conn, new, now).await?
        };
        match made {
            Some(new_repo) => Ok(Created {
                created: true,
                new_repo,
            }),
            None => {
                let stored = self.get_task(&new.id).await?;
                if stored.is_none() {
                    self.check_none_left(&new.id).await?;
                }
                crate::already_there(new, stored)
            }
        }
    }

    async fn remove_blocker(&self, id: &str, blocker: &str) -> Result<bool, Error> {
        let sql = "DELETE FROM task_blockers WHERE task = ? AND blocker = ?";
        let changed = self.run(sql, |q| q.bind(id).bind(blocker)).await?;
        Ok(changed == 1)
    }

    async fn get_task(&self, id: &str) -> Result<Option<Task>, Error> {
        let sql = links::select(&format!("{TASK}, brief"), "WHERE id = $1");
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .map_err(backend)?;
        Ok(tasks(&rows)?.into_iter().next())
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
            .run_claim(
                id,
                &format!(
                    "UPDATE tasks SET owner = ?, state = 'claimed', version = version + 1,
                     lease_until = ?, updated_at = ? WHERE id = ? AND version = ?
                     AND state = 'open' AND {FOR_OWNER} AND NOT {} AND {HAS_ROOM}",
                    links::waits("tasks")
                ),
                |q| {
                    q.bind(owner)
                        .bind(until)
                        .bind(now)
                        .bind(id)
                        .bind(expected_version)
                        .bind(owner)
                        .bind(owner)
                        .bind(now)
                },
            )
            .await?;
        if changed == 1 {
            return Ok(true);
        }
        let free = crate::claimable(self.get_task(id).await?, expected_version);
        self.lost(free, owner, now).await
    }

    async fn claim_next_task(
        &self,
        owner: &str,
        filter: &NextFilter,
        now: i64,
        ttl: i64,
    ) -> Result<Option<NextTask>, Error> {
        crate::check_text("owner", owner)?;
        let until = crate::lease_end(now, ttl)?;
        if let Some(repo) = &filter.repo {
            crate::check_name("repo", repo)?;
        }
        for _ in 0..16 {
            let Some(mut task) = self.pick_next_task(owner, filter, now).await? else {
                return Ok(None);
            };
            let taken_over = task.state == "claimed";
            let won = if taken_over {
                self.reclaim_expired(&task.id, owner, task.version, now, ttl)
                    .await
            } else {
                self.claim_task_leased(&task.id, owner, task.version, now, ttl)
                    .await
            };
            match won {
                Ok(true) => {
                    task.state = "claimed".into();
                    task.owner = Some(owner.to_owned());
                    task.version += 1;
                    task.lease_until = Some(until);
                    task.updated_at = Some(now);
                    return Ok(Some(NextTask { task, taken_over }));
                }
                Ok(false) => {}
                Err(Error::Refused { code, .. })
                    if matches!(&*code, "not_for_you" | "waiting" | "repo_full") => {}
                Err(e) => return Err(e),
            }
        }
        Err(Error::Busy { attempts: 16 })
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
        let changed = if self.holding.load(Ordering::SeqCst) {
            let mut holder = self.holder.lock().await;
            reclaim(
                self.locked(&mut holder).await?,
                id,
                owner,
                version,
                now,
                until,
            )
            .await?
        } else {
            let mut conn = self.pool.acquire().await.map_err(backend)?;
            reclaim(&mut conn, id, owner, version, now, until).await?
        };
        if changed {
            return Ok(true);
        }
        let free = crate::lapsed(self.get_task(id).await?, version, now);
        self.lost(free, owner, now).await
    }

    async fn list_tasks(&self, state: Option<&str>) -> Result<Vec<Task>, Error> {
        let filter = format!("WHERE {}", links::filter(state, "$1"));
        // Cast, so that the empty column is text like the brief that `task` expects.
        let sql = links::select(&format!("{TASK}, CAST(NULL AS TEXT)"), &filter);
        let mut query = sqlx::query(AssertSqlSafe(sql));
        if let Some(state) = state {
            query = query.bind(state);
        }
        let rows = read_all(query, &self.pool, task).await?;
        Ok(links::gather(rows))
    }

    async fn snapshot(&self) -> Result<Snapshot, Error> {
        let mut tx = self.begin_snapshot().await?;
        let board = read_board(&mut tx).await?;
        tx.commit().await.map_err(backend)?;
        Ok(board)
    }

    async fn snapshot_rows(
        &self,
        take: impl FnMut(SnapshotRow) -> Result<(), Error> + Send + 'static,
    ) -> Result<(), Error> {
        let mut tx = self.begin_snapshot().await?;
        let mut aside = Aside {
            take: Some(take),
            threads: Arc::clone(&self.writers),
        };
        each_row(&mut tx, &mut aside).await?;
        tx.commit().await.map_err(backend)
    }

    async fn restore(&self, board: &Snapshot, now: i64) -> Result<(), Error> {
        crate::check_board(board)?;
        let board = board.restored(now);
        if self.holding.load(Ordering::SeqCst) {
            let mut holder = self.holder.lock().await;
            restore(self.locked(&mut holder).await?, &board).await
        } else {
            let mut conn = self.pool.acquire().await.map_err(backend)?;
            restore(&mut conn, &board).await
        }
    }

    async fn restore_rows(&self, rows: &mut dyn RestoreRows, now: i64) -> Result<(), Error> {
        let mut rows = Restored::checked(rows, now)?;
        if self.holding.load(Ordering::SeqCst) {
            let mut holder = self.holder.lock().await;
            restore_rows(self.locked(&mut holder).await?, &mut rows).await
        } else {
            let mut conn = self.pool.acquire().await.map_err(backend)?;
            restore_rows(&mut conn, &mut rows).await
        }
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
        if outcome == "failed" {
            return if self.holding.load(Ordering::SeqCst) {
                let mut holder = self.holder.lock().await;
                fail(self.locked(&mut holder).await?, id, owner, version, now).await
            } else {
                let mut conn = self.pool.acquire().await.map_err(backend)?;
                fail(&mut conn, id, owner, version, now).await
            };
        }
        let changed = self
            .run(
                "UPDATE tasks SET state = ?, lease_until = NULL, updated_at = ?
                 WHERE id = ? AND owner = ? AND version = ? AND state = 'claimed'
                 AND (lease_until IS NULL OR lease_until > ?)",
                |q| {
                    q.bind(outcome)
                        .bind(now)
                        .bind(id)
                        .bind(owner)
                        .bind(version)
                        .bind(now)
                },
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
                 lease_until = NULL, updated_at = ?
                 WHERE id = ? AND owner = ? AND version = ? AND state = 'claimed'
                 AND (lease_until IS NULL OR lease_until > ?)",
                |q| q.bind(now).bind(id).bind(owner).bind(version).bind(now),
            )
            .await?;
        Ok(changed == 1)
    }

    async fn assign_task(
        &self,
        id: &str,
        assignee: Option<&str>,
        expected_version: i64,
        now: i64,
    ) -> Result<bool, Error> {
        crate::check_assignee(assignee)?;
        if self.holding.load(Ordering::SeqCst) {
            let mut holder = self.holder.lock().await;
            assign(
                self.locked(&mut holder).await?,
                id,
                assignee,
                expected_version,
                now,
            )
            .await
        } else {
            let mut conn = self.pool.acquire().await.map_err(backend)?;
            assign(&mut conn, id, assignee, expected_version, now).await
        }
    }

    async fn cancel_task(&self, id: &str, expected_version: i64, now: i64) -> Result<bool, Error> {
        if self.holding.load(Ordering::SeqCst) {
            let mut holder = self.holder.lock().await;
            cancel(self.locked(&mut holder).await?, id, expected_version, now).await
        } else {
            let mut conn = self.pool.acquire().await.map_err(backend)?;
            cancel(&mut conn, id, expected_version, now).await
        }
    }

    async fn reopen_task(&self, id: &str, expected_version: i64, now: i64) -> Result<bool, Error> {
        if self.holding.load(Ordering::SeqCst) {
            let mut holder = self.holder.lock().await;
            reopen(self.locked(&mut holder).await?, id, expected_version, now).await
        } else {
            let mut conn = self.pool.acquire().await.map_err(backend)?;
            reopen(&mut conn, id, expected_version, now).await
        }
    }

    async fn set_repo_limit(&self, repo: &str, limit: Option<i64>) -> Result<(), Error> {
        crate::check_repo_limit(repo, limit)?;
        match limit {
            None => {
                self.run("DELETE FROM repo_limits WHERE repo = ?", |q| q.bind(repo))
                    .await
            }
            Some(limit) => {
                self.run(
                    "INSERT INTO repo_limits (repo, max_claims) VALUES (?, ?)
                     ON CONFLICT (repo) DO UPDATE SET max_claims = excluded.max_claims",
                    |q| q.bind(repo).bind(limit),
                )
                .await
            }
        }
        .map(drop)
    }

    async fn list_repos(&self, now: i64) -> Result<Vec<Repo>, Error> {
        let rows = sqlx::query(
            "SELECT repo, MAX(max_claims), SUM(live) FROM (
               SELECT repo, CAST(NULL AS BIGINT) AS max_claims, CASE WHEN state = 'claimed'
                 AND (lease_until IS NULL OR lease_until > $1) THEN 1 ELSE 0 END AS live
               FROM tasks WHERE repo IS NOT NULL AND state NOT IN ('done', 'failed', 'cancelled')
               UNION ALL SELECT repo, max_claims, 0 FROM repo_limits) r
             GROUP BY repo ORDER BY repo COLLATE \"C\"",
        )
        .bind(now)
        .fetch_all(&self.pool)
        .await
        .map_err(backend)?;
        rows.iter()
            .map(repo)
            .collect::<Result<_, _>>()
            .map_err(backend)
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
                "INSERT INTO notes (id, ts, author, kind, body, task, received_at)
                 SELECT ?, ?, ?, ?, ?, ?, ? WHERE EXISTS (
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
                        .bind(now)
                        .bind(task_id)
                        .bind(owner)
                        .bind(version)
                        .bind(now)
                },
            )
            .await?;
        Ok(changed == 1 || self.get_note(&n.id).await?.is_some())
    }

    async fn insert_note_on_task(&self, n: &Note, task_id: &str, now: i64) -> Result<(), Error> {
        crate::check_note(n)?;
        crate::check_text("task", task_id)?;
        let changed = self
            .run(
                "INSERT INTO notes (id, ts, author, kind, body, task, received_at)
                 SELECT ?, ?, ?, ?, ?, ?, ?
                 WHERE EXISTS (SELECT 1 FROM tasks WHERE id = ?)
                 ON CONFLICT (id) DO NOTHING",
                |q| {
                    q.bind(&n.id)
                        .bind(n.ts)
                        .bind(&n.author)
                        .bind(&n.kind)
                        .bind(&n.body)
                        .bind(task_id)
                        .bind(now)
                        .bind(task_id)
                },
            )
            .await?;
        if changed == 1 || self.get_note(&n.id).await?.is_some() {
            return Ok(());
        }
        Err(crate::no_such_task(task_id))
    }

    async fn list_notes(&self, task_id: &str) -> Result<Vec<Note>, Error> {
        let sql = format!("SELECT {NOTE} FROM notes WHERE task = $1 ORDER BY ts, id");
        let query = sqlx::query(AssertSqlSafe(sql)).bind(task_id);
        read_all(query, &self.pool, note).await
    }

    async fn list_recent_notes(&self, filter: &NoteFilter) -> Result<Vec<NoteSummary>, Error> {
        let (newest, texts, limit) = crate::recent_notes(filter, " COLLATE \"C\"")?;
        // The texts are cut outside, or Postgres cuts every note before it picks.
        let sql = numbered_placeholders(&format!(
            "SELECT id, ts, left(author, {NOTE_START_CHARS}), left(kind, {NOTE_START_CHARS}),
             task, received_at, left(body, {NOTE_START_CHARS}), octet_length(body)::bigint
             FROM (SELECT * FROM notes{newest}) n ORDER BY ts DESC, id COLLATE \"C\" DESC"
        ));
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for text in texts {
            query = query.bind(text);
        }
        read_all(query.bind(limit), &self.pool, summary).await
    }

    async fn list_last_notes(&self) -> Result<Vec<NoteSummary>, Error> {
        let query = sqlx::query(AssertSqlSafe(last_notes_sql()));
        read_all(query, &self.pool, summary).await
    }

    async fn insert_failure(&self, f: &Failure) -> Result<(), Error> {
        failures::check_new_failure(f)?;
        let files = json::encode_files(&f.files);
        let sql = format!(
            "INSERT INTO failures ({FAILURE})
             SELECT ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
             WHERE EXISTS (SELECT 1 FROM tasks WHERE id = ?)
               AND (CAST(? AS TEXT) IS NULL OR EXISTS (SELECT 1 FROM failures WHERE id = ?))
             ON CONFLICT (id) DO NOTHING"
        );
        let changed = self
            .run(&sql, |q| {
                q.bind(&f.id)
                    .bind(&f.task)
                    .bind(f.claim_version)
                    .bind(&f.kind)
                    .bind(&f.author)
                    .bind(f.ts)
                    .bind(&f.start_commit)
                    .bind(&f.fingerprint)
                    .bind(&f.summary)
                    .bind(&files)
                    .bind(&f.parent)
                    .bind(&f.task)
                    .bind(&f.parent)
                    .bind(&f.parent)
            })
            .await?;
        if changed == 1 {
            return Ok(());
        }
        let stored = self.get_failure(&f.id).await?;
        if stored.is_none() && self.get_task(&f.task).await?.is_none() {
            return Err(crate::no_such_task(&f.task));
        }
        let parent = f.parent.as_deref().unwrap_or_default();
        failures::not_written("failure", stored, |s| s.differs(f), parent)
    }

    async fn get_failure(&self, id: &str) -> Result<Option<Failure>, Error> {
        let sql = format!("SELECT {FAILURE} FROM failures WHERE id = $1");
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(backend)?;
        row.as_ref().map(failure).transpose().map_err(backend)
    }

    async fn list_recent_failures(&self, filter: &FailureFilter) -> Result<Vec<Failure>, Error> {
        let (newest, texts, limit) = crate::recent_failures(filter, " COLLATE \"C\"")?;
        let sql = numbered_placeholders(&format!("SELECT {FAILURE} FROM failures{newest}"));
        let mut query = sqlx::query(AssertSqlSafe(sql));
        for text in texts {
            query = query.bind(text);
        }
        read_all(query.bind(limit), &self.pool, failure).await
    }

    async fn list_failures(&self) -> Result<Vec<Failure>, Error> {
        let sql = format!("SELECT {FAILURE} FROM failures ORDER BY id COLLATE \"C\"");
        read_all(sqlx::query(AssertSqlSafe(sql)), &self.pool, failure).await
    }

    async fn insert_failure_event(&self, e: &FailureEvent) -> Result<(), Error> {
        crate::check_failure_event(e)?;
        let sql = format!(
            "INSERT INTO failure_events ({FAILURE_EVENT})
             SELECT ?, ?, ?, ?, ?, ?
             WHERE EXISTS (SELECT 1 FROM failures WHERE id = ?)
             ON CONFLICT (id) DO NOTHING"
        );
        let changed = self
            .run(&sql, |q| {
                q.bind(&e.id)
                    .bind(&e.failure)
                    .bind(e.ts)
                    .bind(&e.what)
                    .bind(&e.author)
                    .bind(&e.result)
                    .bind(&e.failure)
            })
            .await?;
        if changed == 1 {
            return Ok(());
        }
        let stored = self.get_failure_event(&e.id).await?;
        failures::not_written("event", stored, |s| s.differs(e), &e.failure)
    }

    async fn get_failure_event(&self, id: &str) -> Result<Option<FailureEvent>, Error> {
        let sql = format!("SELECT {FAILURE_EVENT} FROM failure_events WHERE id = $1");
        let query = sqlx::query(AssertSqlSafe(sql)).bind(id);
        Ok(read_all(query, &self.pool, failure_event).await?.pop())
    }

    async fn list_failure_events(&self, failure: &str) -> Result<Vec<FailureEvent>, Error> {
        let sql = format!(
            "SELECT {FAILURE_EVENT} FROM failure_events WHERE failure = $1
             ORDER BY ts, what COLLATE \"C\", author COLLATE \"C\", result COLLATE \"C\",
             id COLLATE \"C\""
        );
        let query = sqlx::query(AssertSqlSafe(sql)).bind(failure);
        read_all(query, &self.pool, failure_event).await
    }

    async fn insert_lesson(&self, l: &Lesson) -> Result<(), Error> {
        crate::check_lesson(l)?;
        let paths = json::encode_paths(&l.paths);
        let sql = format!(
            "INSERT INTO lessons ({LESSON})
             SELECT ?, ?, ?, ?, ?, ?, ?, ?, ?
             WHERE EXISTS (SELECT 1 FROM failures WHERE id = ?)
             ON CONFLICT (id) DO NOTHING"
        );
        let changed = self
            .run(&sql, |q| {
                q.bind(&l.id)
                    .bind(&l.failure)
                    .bind(&l.repo)
                    .bind(&paths)
                    .bind(&l.text)
                    .bind(&l.state)
                    .bind(l.times_shown)
                    .bind(l.times_failed_after)
                    .bind(&l.test)
                    .bind(&l.failure)
            })
            .await?;
        if changed == 1 {
            return Ok(());
        }
        let stored = self.get_lesson(&l.id).await?;
        failures::not_written("lesson", stored, |s| s.differs(l), &l.failure)
    }

    async fn get_lesson(&self, id: &str) -> Result<Option<Lesson>, Error> {
        let sql = format!("SELECT {LESSON} FROM lessons WHERE id = $1");
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(backend)?;
        row.as_ref().map(lesson).transpose().map_err(backend)
    }

    async fn list_lessons_for(&self, filter: &LessonFilter) -> Result<Vec<Lesson>, Error> {
        filter.check()?;
        let sql = format!(
            "SELECT {LESSON} FROM lessons WHERE repo = $1 AND id COLLATE \"C\" > $2
             ORDER BY id COLLATE \"C\""
        );
        let query = sqlx::query(AssertSqlSafe(sql));
        let mut rows = query
            .bind(&filter.repo)
            .bind(filter.first())
            .fetch(&self.pool);
        let mut lessons = failures::LessonsFor::new(filter);
        let mut read = 0_usize;
        while !lessons.is_full()
            && let Some(row) = poll_fn(|cx| rows.as_mut().poll_next(cx)).await
        {
            lessons.offer(lesson(&row.map_err(backend)?).map_err(backend)?);
            read += 1;
            if read.is_multiple_of(TURN) {
                yield_now().await;
            }
        }
        Ok(lessons.kept())
    }

    async fn list_lessons(&self) -> Result<Vec<Lesson>, Error> {
        let sql = format!("SELECT {LESSON} FROM lessons ORDER BY id COLLATE \"C\"");
        read_all(sqlx::query(AssertSqlSafe(sql)), &self.pool, lesson).await
    }

    async fn count_lesson_shown(&self, id: &str) -> Result<bool, Error> {
        let sql = count_one("times_shown", "?");
        Ok(self.run(&sql, |q| q.bind(id)).await? == 1)
    }

    async fn count_lesson_failed_after(&self, id: &str) -> Result<bool, Error> {
        let sql = count_one("times_failed_after", "?");
        Ok(self.run(&sql, |q| q.bind(id)).await? == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without the index it would read every note of the board.
    #[tokio::test]
    async fn the_last_notes_are_found_in_the_index() {
        let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
            assert!(
                std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
                "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
            );
            eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
            return;
        };
        let schema = format!("last_notes_plan_{}", std::process::id());
        let s = PgStore::open_in_schema(&url, &schema).await.unwrap();
        s.migrate().await.unwrap();
        for sql in [
            "INSERT INTO tasks (id, title, state, version)
             SELECT 't' || i, 'x', 'open', 0 FROM generate_series(0, 9) i",
            "INSERT INTO notes (id, ts, author, kind, body, task)
             SELECT 'n' || i, i, 'ann', 'k', repeat('b', 1000), 't' || i % 10
             FROM generate_series(1, 5000) i",
            "ANALYZE tasks, notes",
        ] {
            sqlx::query(sql).execute(&s.pool).await.unwrap();
        }
        let sql = AssertSqlSafe(format!("EXPLAIN {}", last_notes_sql()));
        let plan: Vec<String> = sqlx::query_scalar(sql).fetch_all(&s.pool).await.unwrap();
        let plan = plan.join("\n");
        let drop = AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE"));
        sqlx::query(drop).execute(&s.pool).await.unwrap();
        assert!(plan.contains("using notes_last_by_task on notes"), "{plan}");
        assert!(!plan.contains("Seq Scan on notes"), "{plan}");
        // The index gives the order, so only entries of one second with the same start of
        // their ids are sorted by the whole id.
        let (_, below) = plan.split_once("->  Limit").expect("a Limit in the plan");
        assert!(!below.contains("->  Sort "), "{plan}");
        let presorted = below.lines().find(|l| l.contains("Presorted Key:"));
        assert!(presorted.is_none_or(|l| l.contains("l.id, 256")), "{plan}");
    }
}
