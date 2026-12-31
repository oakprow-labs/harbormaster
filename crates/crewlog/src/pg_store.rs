use std::future::poll_fn;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgConnection, PgExecutor, PgPoolOptions, PgRow};
use sqlx::{AssertSqlSafe, ConnectOptions, Connection, PgPool, Postgres, Row, Transaction};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::task::yield_now;
use tokio::time::{sleep, timeout};

use crate::schema::{self, SCHEMA_NUMBER, Step};
use crate::{
    Blocker, Claims, Created, Error, Expected, Failure, FailureEvent, INDEXES, Lesson, Link,
    NEW_REPO, NOTE_START_CHARS, NewTask, Note, NoteFilter, NoteSummary, Repo, RepoLimit,
    RestoreRows, Snapshot, SnapshotRow, SnapshotRows, Store, Task, TaskEnd, check_source, failures,
    json, links, numbered_placeholders,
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

    /// `run` for the statement of a claim or takeover of the task `id`.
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

async fn add_indexes(conn: &mut PgConnection) -> Result<(), Error> {
    for (name, sql) in INDEXES {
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
        let done = execute(&mut tx, sql.into()).await;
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

async fn read_board(conn: &mut PgConnection) -> Result<Snapshot, Error> {
    // "C" is the order of the bytes, as on Turso, whatever the database's locale is.
    let tasks = format!("SELECT {TASK}, brief FROM tasks ORDER BY id COLLATE \"C\"");
    let tasks = read_all(sqlx::query(AssertSqlSafe(tasks)), &mut *conn, stored_task).await?;
    let notes = format!("SELECT {NOTE} FROM notes ORDER BY ts, id COLLATE \"C\"");
    let notes = read_all(sqlx::query(AssertSqlSafe(notes)), &mut *conn, note).await?;
    let limits = "SELECT repo, max_claims FROM repo_limits ORDER BY repo COLLATE \"C\"";
    let limits = read_all(sqlx::query(limits), &mut *conn, repo_limit).await?;
    let links = "SELECT task, blocker FROM task_blockers
         ORDER BY task COLLATE \"C\", blocker COLLATE \"C\"";
    let links = read_all(sqlx::query(links), &mut *conn, link).await?;
    let ends = "SELECT task, version, state, owner, ended_at FROM task_ends
         ORDER BY task COLLATE \"C\", version";
    let ends = read_all(sqlx::query(ends), &mut *conn, task_end).await?;
    let failures = format!("SELECT {FAILURE} FROM failures ORDER BY id COLLATE \"C\"");
    let failures = read_all(sqlx::query(AssertSqlSafe(failures)), &mut *conn, failure).await?;
    let events = format!(
        "SELECT {FAILURE_EVENT} FROM failure_events
         ORDER BY failure COLLATE \"C\", ts, what COLLATE \"C\", author COLLATE \"C\",
         result COLLATE \"C\", id COLLATE \"C\""
    );
    let events = read_all(
        sqlx::query(AssertSqlSafe(events)),
        &mut *conn,
        failure_event,
    )
    .await?;
    let lessons = format!("SELECT {LESSON} FROM lessons ORDER BY id COLLATE \"C\"");
    let lessons = read_all(sqlx::query(AssertSqlSafe(lessons)), &mut *conn, lesson).await?;
    Ok(Snapshot {
        tasks,
        notes,
        repo_limits: limits,
        links,
        task_ends: ends,
        failures,
        failure_events: events,
        lessons,
    })
}

fn task_with_blocker(row: &PgRow) -> Result<(Task, Option<String>), sqlx::Error> {
    let task = stored_task(row)?;
    let blocker: Option<String> = row.try_get(12)?;
    Ok((task, blocker))
}

async fn send_pg_snapshot(
    tx: &mut PgConnection,
    out: &mpsc::Sender<Result<SnapshotRow, Error>>,
) -> Result<bool, Error> {
    let tasks = "SELECT t.id, t.title, t.state, t.owner, t.version, t.lease_until,
         t.repo, t.assignee, t.created_by, t.created_at, t.updated_at, t.brief, b.blocker
         FROM tasks t LEFT JOIN task_blockers b ON b.task = t.id
         ORDER BY t.id COLLATE \"C\", b.blocker COLLATE \"C\"";
    {
        let mut rows = sqlx::query(AssertSqlSafe(tasks)).fetch(&mut *tx);
        let mut current: Option<(Task, Vec<String>)> = None;
        while let Some(row) = poll_fn(|cx| rows.as_mut().poll_next(cx)).await {
            let row = row.map_err(backend)?;
            let (task, blocker) = task_with_blocker(&row).map_err(backend)?;
            if let Some((cur, blockers)) = &mut current {
                if cur.id == task.id {
                    if let Some(b) = blocker {
                        blockers.push(b);
                    }
                    continue;
                }
                let (cur, blockers) = current.take().unwrap();
                if out
                    .send(Ok(SnapshotRow::Task {
                        task: cur,
                        blocked_by: blockers,
                    }))
                    .await
                    .is_err()
                {
                    return Ok(false);
                }
            }
            current = Some((task, blocker.into_iter().collect()));
        }
        if let Some((task, blocked_by)) = current
            && out
                .send(Ok(SnapshotRow::Task { task, blocked_by }))
                .await
                .is_err()
        {
            return Ok(false);
        }
    }
    let queries = [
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
    ];
    for (index, sql) in queries.iter().enumerate() {
        let mut rows = sqlx::query(AssertSqlSafe(sql.as_str())).fetch(&mut *tx);
        while let Some(row) = poll_fn(|cx| rows.as_mut().poll_next(cx)).await {
            let row = row.map_err(backend)?;
            let item = match index {
                0 => SnapshotRow::Note(note(&row).map_err(backend)?),
                1 => SnapshotRow::RepoLimit(repo_limit(&row).map_err(backend)?),
                2 => SnapshotRow::TaskEnd(task_end(&row).map_err(backend)?),
                3 => SnapshotRow::Failure(failure(&row).map_err(backend)?),
                4 => SnapshotRow::FailureEvent(failure_event(&row).map_err(backend)?),
                _ => SnapshotRow::Lesson(lesson(&row).map_err(backend)?),
            };
            if out.send(Ok(item)).await.is_err() {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

async fn insert_row(tx: &mut PgConnection, row: &SnapshotRow) -> Result<(), Error> {
    match row {
        SnapshotRow::Task {
            task: t,
            blocked_by,
        } => {
            let insert = format!(
                "INSERT INTO tasks ({TASK}, brief)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)"
            );
            sqlx::query(AssertSqlSafe(insert.as_str()))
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
                .bind(&t.brief)
                .execute(&mut *tx)
                .await
                .map_err(|e| refused_row("task", &t.id, &e))?;
            for blocker in blocked_by {
                sqlx::query("INSERT INTO task_blockers (task, blocker) VALUES ($1, $2)")
                    .bind(&t.id)
                    .bind(blocker)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| refused_row("task link", &t.id, &e))?;
            }
        }
        SnapshotRow::Note(n) => {
            let insert = format!("INSERT INTO notes ({NOTE}) VALUES ($1, $2, $3, $4, $5, $6, $7)");
            sqlx::query(AssertSqlSafe(insert.as_str()))
                .bind(&n.id)
                .bind(n.ts)
                .bind(&n.author)
                .bind(&n.kind)
                .bind(&n.body)
                .bind(&n.task)
                .bind(n.received_at)
                .execute(&mut *tx)
                .await
                .map_err(|e| refused_row("note", &n.id, &e))?;
        }
        SnapshotRow::RepoLimit(l) => {
            sqlx::query("INSERT INTO repo_limits (repo, max_claims) VALUES ($1, $2)")
                .bind(&l.repo)
                .bind(l.max_claims)
                .execute(&mut *tx)
                .await
                .map_err(|e| refused_row("repo limit", &l.repo, &e))?;
        }
        SnapshotRow::TaskEnd(e) => {
            sqlx::query(
                "INSERT INTO task_ends (task, version, state, owner, ended_at)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(&e.task)
            .bind(e.version)
            .bind(&e.state)
            .bind(&e.owner)
            .bind(e.ended_at)
            .execute(&mut *tx)
            .await
            .map_err(|cause| refused_row("task end", &e.task, &cause))?;
        }
        SnapshotRow::Failure(f) => {
            let insert = format!(
                "INSERT INTO failures ({FAILURE})
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"
            );
            sqlx::query(AssertSqlSafe(insert.as_str()))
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
                .bind(&f.parent)
                .execute(&mut *tx)
                .await
                .map_err(|cause| refused_row("failure", &f.id, &cause))?;
        }
        SnapshotRow::FailureEvent(e) => {
            let insert = format!(
                "INSERT INTO failure_events ({FAILURE_EVENT})
                 VALUES ($1, $2, $3, $4, $5, $6)"
            );
            sqlx::query(AssertSqlSafe(insert.as_str()))
                .bind(&e.id)
                .bind(&e.failure)
                .bind(e.ts)
                .bind(&e.what)
                .bind(&e.author)
                .bind(&e.result)
                .execute(&mut *tx)
                .await
                .map_err(|cause| refused_row("failure event", &e.id, &cause))?;
        }
        SnapshotRow::Lesson(l) => {
            let insert = format!(
                "INSERT INTO lessons ({LESSON}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)"
            );
            sqlx::query(AssertSqlSafe(insert.as_str()))
                .bind(&l.id)
                .bind(&l.failure)
                .bind(&l.repo)
                .bind(json::encode_paths(&l.paths))
                .bind(&l.text)
                .bind(&l.state)
                .bind(l.times_shown)
                .bind(l.times_failed_after)
                .bind(&l.test)
                .execute(&mut *tx)
                .await
                .map_err(|cause| refused_row("lesson", &l.id, &cause))?;
        }
    }
    Ok(())
}

async fn check_pg_query<F>(
    tx: &mut PgConnection,
    sql: &str,
    read: F,
    expected: &mut Expected<'_>,
) -> Result<(), Error>
where
    F: Fn(&PgRow) -> Result<SnapshotRow, sqlx::Error>,
{
    let mut rows = sqlx::query(AssertSqlSafe(sql)).fetch(&mut *tx);
    while let Some(row) = poll_fn(|cx| rows.as_mut().poll_next(cx)).await {
        let row = row.map_err(backend)?;
        expected.expect(read(&row).map_err(backend)?)?;
    }
    Ok(())
}

async fn check_pg_rows(
    tx: &mut PgConnection,
    rows: &mut dyn RestoreRows,
    now: i64,
) -> Result<(), Error> {
    let mut expected = Expected::new(rows, now);
    let tasks = "SELECT t.id, t.title, t.state, t.owner, t.version, t.lease_until,
         t.repo, t.assignee, t.created_by, t.created_at, t.updated_at, t.brief, b.blocker
         FROM tasks t LEFT JOIN task_blockers b ON b.task = t.id
         ORDER BY t.id COLLATE \"C\", b.blocker COLLATE \"C\"";
    {
        let mut got = sqlx::query(AssertSqlSafe(tasks)).fetch(&mut *tx);
        let mut current: Option<(Task, Vec<String>)> = None;
        while let Some(row) = poll_fn(|cx| got.as_mut().poll_next(cx)).await {
            let row = row.map_err(backend)?;
            let (task, blocker) = task_with_blocker(&row).map_err(backend)?;
            if let Some((cur, blockers)) = &mut current {
                if cur.id == task.id {
                    if let Some(b) = blocker {
                        blockers.push(b);
                    }
                    continue;
                }
                let (cur, blockers) = current.take().unwrap();
                expected.expect(SnapshotRow::Task {
                    task: cur,
                    blocked_by: blockers,
                })?;
            }
            current = Some((task, blocker.into_iter().collect()));
        }
        if let Some((task, blocked_by)) = current {
            expected.expect(SnapshotRow::Task { task, blocked_by })?;
        }
    }
    check_pg_query(
        tx,
        &format!("SELECT {NOTE} FROM notes ORDER BY ts, id COLLATE \"C\""),
        |row| Ok(SnapshotRow::Note(note(row)?)),
        &mut expected,
    )
    .await?;
    check_pg_query(
        tx,
        "SELECT repo, max_claims FROM repo_limits ORDER BY repo COLLATE \"C\"",
        |row| Ok(SnapshotRow::RepoLimit(repo_limit(row)?)),
        &mut expected,
    )
    .await?;
    check_pg_query(
        tx,
        "SELECT task, version, state, owner, ended_at FROM task_ends
         ORDER BY task COLLATE \"C\", version",
        |row| Ok(SnapshotRow::TaskEnd(task_end(row)?)),
        &mut expected,
    )
    .await?;
    check_pg_query(
        tx,
        &format!("SELECT {FAILURE} FROM failures ORDER BY id COLLATE \"C\""),
        |row| Ok(SnapshotRow::Failure(failure(row)?)),
        &mut expected,
    )
    .await?;
    check_pg_query(
        tx,
        &format!(
            "SELECT {FAILURE_EVENT} FROM failure_events
             ORDER BY failure COLLATE \"C\", ts, what COLLATE \"C\", author COLLATE \"C\",
             result COLLATE \"C\", id COLLATE \"C\""
        ),
        |row| Ok(SnapshotRow::FailureEvent(failure_event(row)?)),
        &mut expected,
    )
    .await?;
    check_pg_query(
        tx,
        &format!("SELECT {LESSON} FROM lessons ORDER BY id COLLATE \"C\""),
        |row| Ok(SnapshotRow::Lesson(lesson(row)?)),
        &mut expected,
    )
    .await?;
    expected.done()
}

async fn restore_rows(
    conn: &mut PgConnection,
    rows: &mut dyn RestoreRows,
    now: i64,
) -> Result<(), Error> {
    // Before the upgrade, so that a database with rows is not upgraded either.
    check_empty(conn).await?;
    check_source(rows)?;
    upgrade(conn, &STEPS).await?;
    let mut tx = begin_locked(conn).await?;
    let done = restore_in_rows(&mut tx, rows, now).await;
    end(tx, done).await
}

async fn restore_in_rows(
    tx: &mut PgConnection,
    rows: &mut dyn RestoreRows,
    now: i64,
) -> Result<(), Error> {
    check_empty(tx).await?;
    rows.rewind().map_err(Error::Backend)?;
    loop {
        let row = match rows.next_row() {
            Ok(Some(row)) => row,
            Ok(None) => break,
            Err(e) => return Err(Error::Backend(e)),
        };
        row.check()?;
        insert_row(tx, &row.restored(now)).await?;
    }
    rows.rewind().map_err(Error::Backend)?;
    check_pg_rows(tx, rows, now).await
}

async fn write_board(conn: &mut PgConnection, board: &Snapshot) -> Result<(), Error> {
    let insert = format!(
        "INSERT INTO tasks ({TASK}, brief)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)"
    );
    for t in &board.tasks {
        sqlx::query(AssertSqlSafe(insert.as_str()))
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
            .bind(&t.brief)
            .execute(&mut *conn)
            .await
            .map_err(|e| refused_row("task", &t.id, &e))?;
    }
    let insert = format!("INSERT INTO notes ({NOTE}) VALUES ($1, $2, $3, $4, $5, $6, $7)");
    for n in &board.notes {
        sqlx::query(AssertSqlSafe(insert.as_str()))
            .bind(&n.id)
            .bind(n.ts)
            .bind(&n.author)
            .bind(&n.kind)
            .bind(&n.body)
            .bind(&n.task)
            .bind(n.received_at)
            .execute(&mut *conn)
            .await
            .map_err(|e| refused_row("note", &n.id, &e))?;
    }
    for l in &board.repo_limits {
        sqlx::query("INSERT INTO repo_limits (repo, max_claims) VALUES ($1, $2)")
            .bind(&l.repo)
            .bind(l.max_claims)
            .execute(&mut *conn)
            .await
            .map_err(|e| refused_row("repo limit", &l.repo, &e))?;
    }
    for l in &board.links {
        sqlx::query("INSERT INTO task_blockers (task, blocker) VALUES ($1, $2)")
            .bind(&l.task)
            .bind(&l.blocker)
            .execute(&mut *conn)
            .await
            .map_err(|e| refused_row("task link", &l.task, &e))?;
    }
    for e in &board.task_ends {
        sqlx::query(
            "INSERT INTO task_ends (task, version, state, owner, ended_at)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&e.task)
        .bind(e.version)
        .bind(&e.state)
        .bind(&e.owner)
        .bind(e.ended_at)
        .execute(&mut *conn)
        .await
        .map_err(|cause| refused_row("task end", &e.task, &cause))?;
    }
    let insert = format!(
        "INSERT INTO failures ({FAILURE})
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"
    );
    for f in &board.failures {
        sqlx::query(AssertSqlSafe(insert.as_str()))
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
            .bind(&f.parent)
            .execute(&mut *conn)
            .await
            .map_err(|cause| refused_row("failure", &f.id, &cause))?;
    }
    let insert =
        format!("INSERT INTO failure_events ({FAILURE_EVENT}) VALUES ($1, $2, $3, $4, $5, $6)");
    for e in &board.failure_events {
        sqlx::query(AssertSqlSafe(insert.as_str()))
            .bind(&e.id)
            .bind(&e.failure)
            .bind(e.ts)
            .bind(&e.what)
            .bind(&e.author)
            .bind(&e.result)
            .execute(&mut *conn)
            .await
            .map_err(|cause| refused_row("failure event", &e.id, &cause))?;
    }
    let insert =
        format!("INSERT INTO lessons ({LESSON}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)");
    for l in &board.lessons {
        sqlx::query(AssertSqlSafe(insert.as_str()))
            .bind(&l.id)
            .bind(&l.failure)
            .bind(&l.repo)
            .bind(json::encode_paths(&l.paths))
            .bind(&l.text)
            .bind(&l.state)
            .bind(l.times_shown)
            .bind(l.times_failed_after)
            .bind(&l.test)
            .execute(&mut *conn)
            .await
            .map_err(|cause| refused_row("lesson", &l.id, &cause))?;
    }
    Ok(())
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
            .run_claim(
                id,
                &format!(
                    "UPDATE tasks SET owner = ?, version = version + 1, lease_until = ?,
                     updated_at = ?
                     WHERE id = ? AND version = ? AND state = 'claimed'
                     AND lease_until IS NOT NULL AND lease_until <= ?
                     AND {FOR_OWNER} AND NOT {} AND {HAS_ROOM}",
                    links::waits("tasks")
                ),
                |q| {
                    q.bind(owner)
                        .bind(until)
                        .bind(now)
                        .bind(id)
                        .bind(version)
                        .bind(now)
                        .bind(owner)
                        .bind(owner)
                        .bind(now)
                },
            )
            .await?;
        if changed == 1 {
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
        // At a lower level each statement would see a moment of its own.
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .await
            .map_err(backend)?;
        schema::check_current(&STEPS, schema_number(&mut tx).await?)?;
        let board = read_board(&mut tx).await?;
        tx.commit().await.map_err(backend)?;
        Ok(board)
    }

    async fn snapshot_rows(&self) -> Result<SnapshotRows, Error> {
        let (row_tx, row_rx) = mpsc::channel(8);
        let (ready_tx, ready_rx) = oneshot::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&finished);
        let pool = self.pool.clone();
        tokio::spawn(async move {
            let mut ready = Some(ready_tx);
            let outcome: Result<(), Error> = async {
                let mut tx = pool
                    .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                    .await
                    .map_err(backend)?;
                schema::check_current(&STEPS, schema_number(&mut tx).await?)?;
                if let Some(r) = ready.take() {
                    let _ = r.send(Ok(()));
                }
                let keep = send_pg_snapshot(&mut tx, &row_tx).await?;
                if keep {
                    tx.commit().await.map_err(backend)?;
                }
                Ok(())
            }
            .await;
            if let Err(e) = outcome {
                if let Some(r) = ready.take() {
                    let _ = r.send(Err(e));
                } else {
                    let _ = row_tx.send(Err(e)).await;
                }
            }
            done.store(true, Ordering::Release);
        });
        match ready_rx.await {
            Ok(Ok(())) => Ok(SnapshotRows::from_channel(row_rx, finished)),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(Error::Backend("the database panicked in a snapshot".into())),
        }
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
        if self.holding.load(Ordering::SeqCst) {
            let mut holder = self.holder.lock().await;
            restore_rows(self.locked(&mut holder).await?, rows, now).await
        } else {
            let mut conn = self.pool.acquire().await.map_err(backend)?;
            restore_rows(&mut conn, rows, now).await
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
        let changed = self
            .run(
                "UPDATE tasks SET assignee = ?, state = 'open', owner = NULL,
                 version = version + 1, lease_until = NULL, updated_at = ?
                 WHERE id = ? AND version = ? AND (state = 'open' OR (state = 'claimed'
                 AND lease_until IS NOT NULL AND lease_until <= ?))",
                |q| {
                    q.bind(assignee)
                        .bind(now)
                        .bind(id)
                        .bind(expected_version)
                        .bind(now)
                },
            )
            .await?;
        Ok(changed == 1)
    }

    async fn cancel_task(&self, id: &str, expected_version: i64, now: i64) -> Result<bool, Error> {
        let changed = self
            .run(
                "UPDATE tasks SET state = 'cancelled', owner = NULL, version = version + 1,
                 lease_until = NULL, updated_at = ?
                 WHERE id = ? AND version = ? AND (state = 'open' OR (state = 'claimed'
                 AND lease_until IS NOT NULL AND lease_until <= ?))",
                |q| q.bind(now).bind(id).bind(expected_version).bind(now),
            )
            .await?;
        Ok(changed == 1)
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
        let sql = format!("SELECT {FAILURE_EVENT} FROM failure_events WHERE id = $1");
        let query = sqlx::query(AssertSqlSafe(sql)).bind(&e.id);
        let stored = read_all(query, &self.pool, failure_event).await?.pop();
        failures::not_written("event", stored, |s| s.differs(e), &e.failure)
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
