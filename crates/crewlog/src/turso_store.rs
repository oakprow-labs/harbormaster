use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use turso::transaction::{Transaction, TransactionBehavior};
use turso::{Connection, Database, Row, Value};

use crate::new_mvcc;
use crate::schema::{self, SCHEMA_NUMBER, Step};
use crate::{
    Blocker, Claims, Created, Error, Link, NEW_REPO, NewTask, Note, Repo, RepoLimit, Snapshot,
    Store, Task, TaskEnd, links,
};

const MAX_ATTEMPTS: u32 = 8;
const FIRST_BACKOFF: Duration = Duration::from_millis(5);

const SCHEMA: [&str; 2] = [
    "CREATE TABLE IF NOT EXISTS notes (
        id TEXT PRIMARY KEY,
        ts INTEGER NOT NULL,
        author TEXT NOT NULL,
        kind TEXT NOT NULL,
        body TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS tasks (
        id TEXT PRIMARY KEY,
        title TEXT NOT NULL,
        state TEXT NOT NULL,
        owner TEXT,
        version INTEGER NOT NULL,
        lease_until INTEGER
    )",
];

pub(crate) const STEPS: [Step; SCHEMA_NUMBER as usize] = [
    &["CREATE TABLE IF NOT EXISTS schema_version (
        id INTEGER PRIMARY KEY,
        version INTEGER NOT NULL
    )"],
    &[
        "ALTER TABLE tasks ADD COLUMN repo TEXT",
        "ALTER TABLE tasks ADD COLUMN assignee TEXT",
        "ALTER TABLE tasks ADD COLUMN created_by TEXT",
        "ALTER TABLE tasks ADD COLUMN created_at INTEGER",
        "ALTER TABLE tasks ADD COLUMN updated_at INTEGER",
        "ALTER TABLE tasks ADD COLUMN brief TEXT",
        "ALTER TABLE notes ADD COLUMN task TEXT",
        "ALTER TABLE notes ADD COLUMN received_at INTEGER",
    ],
    &["CREATE TABLE IF NOT EXISTS repo_limits (
        repo TEXT PRIMARY KEY,
        max_claims INTEGER NOT NULL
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
        version INTEGER NOT NULL,
        state TEXT NOT NULL,
        owner TEXT,
        ended_at INTEGER,
        PRIMARY KEY (task, version)
    )"],
];

/// The columns `note` reads.
const NOTE: &str = "id, ts, author, kind, body, task, received_at";
/// The columns `stored_task` reads, but for the last one, which is the brief.
const TASK: &str = "id, title, state, owner, version, lease_until, repo, assignee,
     created_by, created_at, updated_at";

/// Whether the task is for the owner in `?1`, as in `crate::is_for`.
const FOR_OWNER: &str = "(assignee IS NULL OR assignee = ?1
     OR substr(?1, 1, length(assignee) + 1) = assignee || '/')";

/// Whether the task's repo has no limit or a place left at `?5`.
const HAS_ROOM: &str = "NOT EXISTS (SELECT 1 FROM repo_limits l WHERE l.repo = tasks.repo
     AND l.max_claims <= (SELECT COUNT(*) FROM tasks c WHERE c.repo = l.repo
       AND c.state = 'claimed' AND (c.lease_until IS NULL OR c.lease_until > ?5)))";

/// Whether the id in `?1` is in no link.
const NOT_IN_A_LINK: &str =
    "NOT EXISTS (SELECT 1 FROM task_blockers WHERE task = ?1 OR blocker = ?1)";

/// Handle to a background checkpoint loop; dropping it stops the loop.
pub struct CheckpointTask(tokio::task::JoinHandle<()>);

impl CheckpointTask {
    pub(crate) fn new(handle: tokio::task::JoinHandle<()>) -> Self {
        Self(handle)
    }

    pub fn is_finished(&self) -> bool {
        self.0.is_finished()
    }
}

impl Drop for CheckpointTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Store backed by an embedded Turso database in plain WAL mode.
/// Writes go through one connection, and every read and checkpoint opens its
/// own: Turso refuses concurrent use of a single connection (ADR 0018).
/// Writes still share one connection, so callers must serialise them, as the
/// server's writer queue does.
pub struct TursoStore {
    db: Database,
    conn: Connection,
}

fn is_retryable(err: &turso::Error) -> bool {
    matches!(err, turso::Error::Busy(_) | turso::Error::BusySnapshot(_))
}

fn backend(e: turso::Error) -> Error {
    Error::Backend(e.to_string())
}

fn cannot_open(path: &str, e: &turso::Error) -> Error {
    Error::Backend(format!("cannot open {path}: {e}"))
}

/// Turso panics on some damaged files. Here that is an error about the file.
async fn panic_as_corrupt<T>(
    opening: impl Future<Output = Result<T, turso::Error>>,
) -> Result<T, turso::Error> {
    let mut opening = std::pin::pin!(opening);
    std::future::poll_fn(|cx| {
        let poll = AssertUnwindSafe(|| opening.as_mut().poll(cx));
        catch_unwind(poll).unwrap_or_else(|panic| {
            let said = match panic.downcast_ref::<&str>() {
                Some(said) => (*said).to_owned(),
                None => panic.downcast_ref().cloned().unwrap_or_default(),
            };
            Poll::Ready(Err(turso::Error::Corrupt(said)))
        })
    })
    .await
}

fn text(v: Value) -> Result<String, turso::Error> {
    match v {
        Value::Text(s) => Ok(s),
        other => Err(turso::Error::ConversionFailure(format!(
            "expected text, got {other:?}"
        ))),
    }
}

fn int(v: Value) -> Result<i64, turso::Error> {
    match v {
        Value::Integer(i) => Ok(i),
        other => Err(turso::Error::ConversionFailure(format!(
            "expected integer, got {other:?}"
        ))),
    }
}

/// NULL as `None`, and any other value through `read`.
fn nullable<T>(
    v: Value,
    read: fn(Value) -> Result<T, turso::Error>,
) -> Result<Option<T>, turso::Error> {
    match v {
        Value::Null => Ok(None),
        v => read(v).map(Some),
    }
}

/// The table and column that an `ALTER TABLE .. ADD COLUMN ..` statement adds.
fn added_column(sql: &str) -> Option<(&str, &str)> {
    let words: Vec<&str> = sql.split_whitespace().collect();
    match words[..] {
        ["ALTER", "TABLE", table, "ADD", "COLUMN", column, ..] => Some((table, column)),
        _ => None,
    }
}

fn note(row: &Row) -> Result<Note, turso::Error> {
    Ok(Note {
        id: text(row.get_value(0)?)?,
        ts: int(row.get_value(1)?)?,
        author: text(row.get_value(2)?)?,
        kind: text(row.get_value(3)?)?,
        body: text(row.get_value(4)?)?,
        task: nullable(row.get_value(5)?, text)?,
        received_at: nullable(row.get_value(6)?, int)?,
    })
}

/// A task as its row is, without its blockers.
fn stored_task(row: &Row) -> Result<Task, turso::Error> {
    Ok(Task {
        id: text(row.get_value(0)?)?,
        title: text(row.get_value(1)?)?,
        state: text(row.get_value(2)?)?,
        owner: nullable(row.get_value(3)?, text)?,
        version: int(row.get_value(4)?)?,
        lease_until: nullable(row.get_value(5)?, int)?,
        repo: nullable(row.get_value(6)?, text)?,
        assignee: nullable(row.get_value(7)?, text)?,
        created_by: nullable(row.get_value(8)?, text)?,
        created_at: nullable(row.get_value(9)?, int)?,
        updated_at: nullable(row.get_value(10)?, int)?,
        brief: nullable(row.get_value(11)?, text)?,
        blocked_by: Vec::new(),
    })
}

/// A row of `links::select`: the task as a caller sees it, and one of its blockers.
fn task(row: &Row) -> Result<(Task, Option<Blocker>), turso::Error> {
    let mut task = stored_task(row)?;
    task.state = text(row.get_value(12)?)?;
    let blocker = match nullable(row.get_value(13)?, text)? {
        Some(id) => Some(Blocker {
            id,
            state: text(row.get_value(14)?)?,
        }),
        None => None,
    };
    Ok((task, blocker))
}

fn repo_limit(row: &Row) -> Result<RepoLimit, turso::Error> {
    Ok(RepoLimit {
        repo: text(row.get_value(0)?)?,
        max_claims: int(row.get_value(1)?)?,
    })
}

fn link(row: &Row) -> Result<Link, turso::Error> {
    Ok(Link {
        task: text(row.get_value(0)?)?,
        blocker: text(row.get_value(1)?)?,
    })
}

fn task_end(row: &Row) -> Result<TaskEnd, turso::Error> {
    Ok(TaskEnd {
        task: text(row.get_value(0)?)?,
        version: int(row.get_value(1)?)?,
        state: text(row.get_value(2)?)?,
        owner: nullable(row.get_value(3)?, text)?,
        ended_at: nullable(row.get_value(4)?, int)?,
    })
}

fn repo(row: &Row) -> Result<Repo, turso::Error> {
    Ok(Repo {
        repo: text(row.get_value(0)?)?,
        limit: nullable(row.get_value(1)?, int)?,
        claimed: int(row.get_value(2)?)?,
    })
}

fn claims(row: &Row) -> Result<Claims, turso::Error> {
    Ok(Claims {
        limit: nullable(row.get_value(0)?, int)?,
        claimed: int(row.get_value(1)?)?,
        next_end: nullable(row.get_value(2)?, int)?,
    })
}

impl TursoStore {
    /// Opens (creating if needed) the database at `path`; `:memory:` works too.
    pub async fn open(path: &str) -> Result<Self, Error> {
        Self::build(path).await.map_err(|e| cannot_open(path, &e))
    }

    async fn build(path: &str) -> Result<Self, turso::Error> {
        let db = turso::Builder::new_local(path).build().await?;
        let conn = db.connect()?;
        Ok(Self { db, conn })
    }

    /// Opens a database in MVCC mode. The mode is chosen once, when the file
    /// is created (ADR 0012); an existing plain WAL database is refused, never
    /// switched. MVCC needs a file, so `:memory:` is unsupported.
    ///
    /// Turso keeps the MVCC logical log in `<path without its extension>.db-log`
    /// (`crew.db` and `crew.sqlite` both give `crew.db-log`), so two MVCC
    /// databases in one directory must not share a file stem.
    ///
    /// A new database is made in files called `<path>.unfinished.*` and gets its own
    /// name when it is complete, so a program that is cut off meanwhile can start again
    /// (ADR 0084). If `path` is a symbolic link, it is made where that leads. An empty file
    /// that is already there is filled in place. If there is no database at `path` but one of
    /// its logs holds data, it gives `Error::Config`.
    pub async fn open_mvcc(path: &str) -> Result<Self, Error> {
        if path == ":memory:" {
            return Err(Error::Unsupported("MVCC mode on :memory:".into()));
        }
        new_mvcc::make_if_missing(path).await?;
        let existed = std::fs::metadata(path).is_ok_and(|m| m.len() > 0);
        let store = match panic_as_corrupt(Self::build(path)).await {
            Ok(store) => store,
            Err(turso::Error::Corrupt(said)) if new_mvcc::holds_nothing(path) => {
                let [db, log, _, wal] = new_mvcc::files(path).map(|f| f.display().to_string());
                return Err(Error::Backend(format!(
                    "cannot open {path}: a program was cut off while it made this database, \
                     so it cannot be used, but it holds no notes or tasks. Delete {db}, \
                     {wal} and {log}, then start again ({said})"
                )));
            }
            Err(e) => return Err(cannot_open(path, &e)),
        };
        let mode = store.journal_mode().await?;
        if mode == "mvcc" {
            return Ok(store);
        }
        if existed {
            return Err(Error::Config(format!(
                "{path} was created without MVCC (journal mode {mode:?}); it is never switched"
            )));
        }
        store.journal_mode_set("mvcc").await?;
        Ok(store)
    }

    async fn journal_mode(&self) -> Result<String, Error> {
        self.pragma("PRAGMA journal_mode").await
    }

    pub(crate) async fn journal_mode_set(&self, mode: &str) -> Result<(), Error> {
        let got = self
            .pragma(&format!("PRAGMA journal_mode = '{mode}'"))
            .await?;
        if got == mode {
            Ok(())
        } else {
            Err(Error::Backend(format!(
                "journal mode {mode:?} was not applied (got {got:?})"
            )))
        }
    }

    async fn pragma(&self, sql: &str) -> Result<String, Error> {
        let mut rows = self.conn.query(sql, ()).await.map_err(backend)?;
        let row = rows.next().await.map_err(backend)?;
        let out = match row {
            Some(r) => text(r.get_value(0).map_err(backend)?).map_err(backend)?,
            None => String::new(),
        };
        while rows.next().await.map_err(backend)?.is_some() {}
        Ok(out)
    }

    async fn retrying<T, F, Fut>(&self, mut op: F) -> Result<T, Error>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, turso::Error>>,
    {
        let mut backoff = FIRST_BACKOFF;
        for attempt in 1..=MAX_ATTEMPTS {
            match op().await {
                Ok(v) => return Ok(v),
                Err(e) if is_retryable(&e) => {
                    if attempt == MAX_ATTEMPTS {
                        return Err(Error::Busy { attempts: attempt });
                    }
                    tokio::time::sleep(backoff).await;
                    backoff *= 2;
                }
                Err(e) => return Err(backend(e)),
            }
        }
        unreachable!("the loop returns on its last attempt")
    }

    /// Folds the WAL into the database file and truncates it (ADR 0002, point 4).
    pub async fn checkpoint(&self) -> Result<(), Error> {
        self.retrying(|| async {
            let conn = self.db.connect()?;
            let mut rows = conn.query("PRAGMA wal_checkpoint(TRUNCATE)", ()).await?;
            if let Some(row) = rows.next().await?
                && matches!(row.get_value(0)?, Value::Integer(1))
            {
                return Err(turso::Error::Busy("checkpoint blocked".into()));
            }
            while rows.next().await?.is_some() {}
            Ok(())
        })
        .await
    }

    /// Checkpoints every `interval` until the returned handle is dropped or
    /// the store is. Holds only a weak reference, so it never keeps the
    /// store alive. Failures are dropped; use
    /// [`checkpoint_every_with`](Self::checkpoint_every_with) to see them.
    pub fn checkpoint_every(store: &Arc<Self>, interval: Duration) -> CheckpointTask {
        Self::checkpoint_every_with(store, interval, |_| {})
    }

    /// Like [`checkpoint_every`](Self::checkpoint_every), passing each failed
    /// checkpoint to `on_error`. The schedule carries on afterwards.
    /// `on_error` runs on the background task: it must not block, and a panic
    /// in it ends the schedule.
    pub fn checkpoint_every_with(
        store: &Arc<Self>,
        interval: Duration,
        mut on_error: impl FnMut(Error) + Send + 'static,
    ) -> CheckpointTask {
        let weak = Arc::downgrade(store);
        CheckpointTask::new(tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let Some(store) = weak.upgrade() else { return };
                if let Err(e) = store.checkpoint().await {
                    on_error(e);
                }
            }
        }))
    }

    async fn like(&self, pattern: &str) -> Result<Vec<Note>, Error> {
        self.rows(
            &format!(
                "SELECT {NOTE} FROM notes
                 WHERE lower(body) LIKE lower(?1) ESCAPE '\\' ORDER BY ts, id"
            ),
            vec![s(pattern)],
            note,
        )
        .await
    }

    pub(crate) async fn rows<T>(
        &self,
        sql: &str,
        params: Vec<Value>,
        read: fn(&Row) -> Result<T, turso::Error>,
    ) -> Result<Vec<T>, Error> {
        self.retrying(|| async {
            let conn = self.db.connect()?;
            fetch(&conn, sql, params.clone(), read).await
        })
        .await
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
        let sql = "SELECT (SELECT max_claims FROM repo_limits WHERE repo = ?1), COUNT(*),
             MIN(lease_until) FROM tasks
             WHERE repo = ?1 AND state = 'claimed' AND (lease_until IS NULL OR lease_until > ?2)";
        for claims in self
            .rows(sql, vec![s(repo), Value::Integer(now)], claims)
            .await?
        {
            crate::check_room(repo, &claims)?;
        }
        Ok(false)
    }

    /// Refuses the id of a new task that is still in a link.
    async fn check_none_left(&self, id: &str) -> Result<(), Error> {
        let sql = "SELECT task, blocker FROM task_blockers
             WHERE task = ?1 OR blocker = ?1 ORDER BY task, blocker";
        links::check_none_left(id, &self.rows(sql, vec![s(id)], link).await?)
    }

    pub(crate) async fn schema_number(&self) -> Result<i64, Error> {
        self.retrying(|| async { schema_number(&self.db.connect()?).await })
            .await
    }

    pub(crate) async fn upgrade(&self, steps: &[Step]) -> Result<(), Error> {
        let plan = self.upgrade_plan(steps).await?;
        self.apply(steps, &plan).await
    }

    /// The statements that bring this database up to date. Each can run again, and the
    /// number comes last, so an upgrade that was cut off is completed by the next one.
    pub(crate) async fn upgrade_plan(&self, steps: &[Step]) -> Result<Vec<String>, Error> {
        let missing = schema::missing(steps, self.schema_number().await?)?;
        if missing.is_empty() {
            return Ok(vec![]);
        }
        let mut plan = SCHEMA.map(str::to_owned).to_vec();
        let columns = self.columns("tasks").await?;
        if !columns.is_empty() && !columns.iter().any(|c| c == "lease_until") {
            plan.push("ALTER TABLE tasks ADD COLUMN lease_until INTEGER".into());
        }
        plan.extend(missing.iter().copied().flatten().map(|&sql| sql.to_owned()));
        plan.push(schema::write_number(steps));
        Ok(plan)
    }

    pub(crate) async fn apply(&self, steps: &[Step], plan: &[String]) -> Result<(), Error> {
        for sql in plan {
            if self.has_its_column(sql).await? {
                continue;
            }
            let done = self.run(sql, vec![]).await;
            // Another store may have added the column since the check.
            if done.is_err() && !self.has_its_column(sql).await? {
                return done.map(drop);
            }
        }
        // A newer build may have upgraded the database in the meantime.
        schema::missing(steps, self.schema_number().await?).map(drop)
    }

    async fn columns(&self, table: &str) -> Result<Vec<String>, Error> {
        self.rows(&format!("PRAGMA table_info({table})"), vec![], |r| {
            text(r.get_value(1)?)
        })
        .await
    }

    /// Whether `sql` adds a column that is in the table already.
    async fn has_its_column(&self, sql: &str) -> Result<bool, Error> {
        let Some((table, column)) = added_column(sql) else {
            return Ok(false);
        };
        Ok(self.columns(table).await?.iter().any(|c| c == column))
    }

    pub(crate) async fn run(&self, sql: &str, params: Vec<Value>) -> Result<u64, Error> {
        self.retrying(|| self.conn.execute(sql, params.clone()))
            .await
    }
}

async fn fetch<T>(
    conn: &Connection,
    sql: &str,
    params: Vec<Value>,
    read: fn(&Row) -> Result<T, turso::Error>,
) -> Result<Vec<T>, turso::Error> {
    let mut rows = conn.query(sql, params).await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(read(&row)?);
    }
    Ok(out)
}

/// What a transaction did. The outer error is one of the database, which `retrying` can ask
/// again after, and the inner one is for the caller.
type Work<T> = Result<Result<T, Error>, turso::Error>;

/// Commits the transaction if both results are good, and rolls it back if not.
async fn end<T>(tx: Transaction<'_>, work: Work<T>) -> Work<T> {
    if let Ok(Ok(_)) = work {
        tx.commit().await?;
    } else {
        // The caller needs the first error, not this one.
        let _ = tx.rollback().await;
    }
    work
}

/// Adds the task without its links and gives its `new_repo`. `None` if the id has a task or
/// is in a link.
async fn insert_new(
    conn: &Connection,
    new: &NewTask,
    now: i64,
) -> Result<Option<bool>, turso::Error> {
    let sql = format!(
        "INSERT INTO tasks (id, title, state, owner, version, repo, assignee,
         created_by, created_at, updated_at, brief)
         SELECT ?1, ?2, 'open', NULL, 0, ?3, ?4, ?5, ?6, ?6, ?7 WHERE {NOT_IN_A_LINK}
         ON CONFLICT (id) DO NOTHING RETURNING {NEW_REPO}"
    );
    let row = vec![
        s(&new.id),
        s(&new.title),
        text_or_null(&new.repo),
        text_or_null(&new.assignee),
        s(&new.created_by),
        Value::Integer(now),
        text_or_null(&new.brief),
    ];
    let made = fetch(conn, &sql, row, |r| Ok(int(r.get_value(0)?)? != 0)).await?;
    Ok(made.first().copied())
}

/// `insert_new` with the links. The caller rolls back if a blocker does not exist.
async fn insert_linked(conn: &Connection, new: &NewTask, now: i64) -> Work<Option<bool>> {
    let made = insert_new(conn, new, now).await?;
    if made.is_some() {
        let sql = "INSERT INTO task_blockers (task, blocker)
             SELECT ?1, id FROM tasks WHERE id = ?2";
        let mut insert = conn.prepare(sql).await?;
        for blocker in &new.blocked_by {
            if insert.execute(vec![s(&new.id), s(blocker)]).await? == 0 {
                return Ok(Err(crate::no_such_task(blocker)));
            }
        }
    }
    Ok(Ok(made))
}

/// Writes how the task had ended and then reopens it. The caller commits both or neither. A
/// record with the same key can only be one that a task left whose row was deleted by hand.
async fn reopen(conn: &Connection, id: &str, version: i64, now: i64) -> Work<bool> {
    let ended = "id = ?1 AND version = ?2 AND state IN ('failed', 'cancelled')";
    let record = format!(
        "INSERT INTO task_ends (task, version, state, owner, ended_at)
         SELECT id, version, state, owner, updated_at FROM tasks WHERE {ended}
         ON CONFLICT (task, version) DO UPDATE SET state = excluded.state,
         owner = excluded.owner, ended_at = excluded.ended_at"
    );
    let key = vec![s(id), Value::Integer(version)];
    conn.execute(&record, key).await?;
    let sql = format!(
        "UPDATE tasks SET state = 'open', owner = NULL, version = version + 1,
         lease_until = NULL, updated_at = ?3 WHERE {ended}"
    );
    let row = vec![s(id), Value::Integer(version), Value::Integer(now)];
    Ok(Ok(conn.execute(&sql, row).await? == 1))
}

async fn table_exists(conn: &Connection, table: &str) -> Result<bool, turso::Error> {
    let sql = "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1";
    let found = fetch(conn, sql, vec![s(table)], |_| Ok(())).await?;
    Ok(!found.is_empty())
}

async fn schema_number(conn: &Connection) -> Result<i64, turso::Error> {
    if !table_exists(conn, "schema_version").await? {
        return Ok(0);
    }
    let sql = "SELECT version FROM schema_version WHERE id = 1";
    let numbers = fetch(conn, sql, vec![], |r| int(r.get_value(0)?)).await?;
    Ok(numbers.first().copied().unwrap_or(0))
}

/// The number of rows in `table`, 0 if it does not exist.
async fn count(conn: &Connection, table: &str) -> Result<i64, turso::Error> {
    if !table_exists(conn, table).await? {
        return Ok(0);
    }
    let sql = format!("SELECT COUNT(*) FROM {table}");
    let counts = fetch(conn, &sql, vec![], |r| int(r.get_value(0)?)).await?;
    Ok(counts.first().copied().unwrap_or(0))
}

async fn check_empty(conn: &Connection) -> Result<Result<(), Error>, turso::Error> {
    let (tasks, notes) = (count(conn, "tasks").await?, count(conn, "notes").await?);
    let limits = count(conn, "repo_limits").await?;
    let links = count(conn, "task_blockers").await?;
    let ends = count(conn, "task_ends").await?;
    Ok(crate::check_empty(tasks, notes, limits, links, ends))
}

async fn read_board(conn: &Connection) -> Result<Snapshot, turso::Error> {
    let tasks = format!("SELECT {TASK}, brief FROM tasks ORDER BY id");
    let notes = format!("SELECT {NOTE} FROM notes ORDER BY ts, id");
    let limits = "SELECT repo, max_claims FROM repo_limits ORDER BY repo";
    let links = "SELECT task, blocker FROM task_blockers ORDER BY task, blocker";
    let ends = "SELECT task, version, state, owner, ended_at FROM task_ends
         ORDER BY task, version";
    Ok(Snapshot {
        tasks: fetch(conn, &tasks, vec![], stored_task).await?,
        notes: fetch(conn, &notes, vec![], note).await?,
        repo_limits: fetch(conn, limits, vec![], repo_limit).await?,
        links: fetch(conn, links, vec![], link).await?,
        task_ends: fetch(conn, ends, vec![], task_end).await?,
    })
}

async fn write_board(conn: &Connection, board: &Snapshot) -> Result<(), turso::Error> {
    let sql = format!(
        "INSERT INTO tasks ({TASK}, brief)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
    );
    let mut insert = conn.prepare(sql).await?;
    for t in &board.tasks {
        let row = vec![
            s(&t.id),
            s(&t.title),
            s(&t.state),
            text_or_null(&t.owner),
            Value::Integer(t.version),
            int_or_null(t.lease_until),
            text_or_null(&t.repo),
            text_or_null(&t.assignee),
            text_or_null(&t.created_by),
            int_or_null(t.created_at),
            int_or_null(t.updated_at),
            text_or_null(&t.brief),
        ];
        insert.execute(row).await?;
    }
    let sql = format!("INSERT INTO notes ({NOTE}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)");
    let mut insert = conn.prepare(sql).await?;
    for n in &board.notes {
        let row = vec![
            s(&n.id),
            Value::Integer(n.ts),
            s(&n.author),
            s(&n.kind),
            s(&n.body),
            text_or_null(&n.task),
            int_or_null(n.received_at),
        ];
        insert.execute(row).await?;
    }
    let sql = "INSERT INTO repo_limits (repo, max_claims) VALUES (?1, ?2)";
    let mut insert = conn.prepare(sql).await?;
    for l in &board.repo_limits {
        let row = vec![s(&l.repo), Value::Integer(l.max_claims)];
        insert.execute(row).await?;
    }
    let sql = "INSERT INTO task_blockers (task, blocker) VALUES (?1, ?2)";
    let mut insert = conn.prepare(sql).await?;
    for l in &board.links {
        insert.execute(vec![s(&l.task), s(&l.blocker)]).await?;
    }
    let sql = "INSERT INTO task_ends (task, version, state, owner, ended_at)
         VALUES (?1, ?2, ?3, ?4, ?5)";
    let mut insert = conn.prepare(sql).await?;
    for e in &board.task_ends {
        let row = vec![
            s(&e.task),
            Value::Integer(e.version),
            s(&e.state),
            text_or_null(&e.owner),
            int_or_null(e.ended_at),
        ];
        insert.execute(row).await?;
    }
    Ok(())
}

/// Fills an empty database with `board` and reads it back.
async fn fill(conn: &Connection, board: &Snapshot) -> Work<()> {
    if let Err(e) = check_empty(conn).await? {
        return Ok(Err(e));
    }
    write_board(conn, board).await?;
    if read_board(conn).await? != *board {
        return Ok(Err(crate::not_as_written()));
    }
    Ok(Ok(()))
}

fn text_or_null(v: &Option<String>) -> Value {
    v.as_deref().map_or(Value::Null, s)
}

fn int_or_null(v: Option<i64>) -> Value {
    v.map_or(Value::Null, Value::Integer)
}

fn s(v: &str) -> Value {
    Value::Text(v.to_owned())
}

impl Store for TursoStore {
    async fn migrate(&self) -> Result<(), Error> {
        self.upgrade(&STEPS).await
    }

    async fn insert_note(&self, n: &Note, now: i64) -> Result<(), Error> {
        crate::check_note(n)?;
        self.run(
            "INSERT INTO notes (id, ts, author, kind, body, received_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (id) DO NOTHING",
            vec![
                s(&n.id),
                Value::Integer(n.ts),
                s(&n.author),
                s(&n.kind),
                s(&n.body),
                Value::Integer(now),
            ],
        )
        .await
        .map(drop)
    }

    async fn get_note(&self, id: &str) -> Result<Option<Note>, Error> {
        let rows = self
            .rows(
                &format!("SELECT {NOTE} FROM notes WHERE id = ?1"),
                vec![s(id)],
                note,
            )
            .await?;
        Ok(rows.into_iter().next())
    }

    async fn count_notes(&self) -> Result<i64, Error> {
        let rows = self
            .rows("SELECT COUNT(*) FROM notes", vec![], |r| {
                int(r.get_value(0)?)
            })
            .await?;
        Ok(rows.into_iter().next().unwrap_or(0))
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
             SELECT ?1, ?2, 'open', NULL, 0, ?3, ?3
             WHERE {NOT_IN_A_LINK} OR EXISTS (SELECT 1 FROM tasks WHERE id = ?1)"
        );
        let row = vec![s(id), s(title), Value::Integer(now)];
        if self.run(&sql, row).await? == 1 {
            return Ok(());
        }
        self.check_none_left(id).await?;
        Err(crate::deleted_meanwhile())
    }

    async fn create_task(&self, new: &NewTask, now: i64) -> Result<Created, Error> {
        crate::check_new_task(new)?;
        let made = self
            .retrying(|| async {
                if new.blocked_by.is_empty() {
                    return insert_new(&self.conn, new, now).await.map(Ok);
                }
                let mut conn = self.db.connect()?;
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .await?;
                let made = insert_linked(&tx, new, now).await;
                end(tx, made).await
            })
            .await??;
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
        let sql = "DELETE FROM task_blockers WHERE task = ?1 AND blocker = ?2";
        let changed = self.run(sql, vec![s(id), s(blocker)]).await?;
        Ok(changed == 1)
    }

    async fn get_task(&self, id: &str) -> Result<Option<Task>, Error> {
        let sql = links::select(&format!("{TASK}, brief"), "WHERE id = ?1");
        let rows = self.rows(&sql, vec![s(id)], task).await?;
        Ok(links::gather(rows).into_iter().next())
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
                &format!(
                    "UPDATE tasks SET owner = ?1, state = 'claimed', version = version + 1,
                     lease_until = ?4, updated_at = ?5 WHERE id = ?2 AND version = ?3
                     AND state = 'open' AND {FOR_OWNER} AND NOT {} AND {HAS_ROOM}",
                    links::waits("tasks")
                ),
                vec![
                    s(owner),
                    s(id),
                    Value::Integer(expected_version),
                    Value::Integer(until),
                    Value::Integer(now),
                ],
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
                "UPDATE tasks SET lease_until = ?1
                 WHERE id = ?2 AND owner = ?3 AND version = ?4 AND state = 'claimed'
                 AND lease_until IS NOT NULL AND lease_until > ?5",
                vec![
                    Value::Integer(until),
                    s(id),
                    s(owner),
                    Value::Integer(version),
                    Value::Integer(now),
                ],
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
                &format!(
                    "UPDATE tasks SET owner = ?1, version = version + 1, lease_until = ?2,
                     updated_at = ?5
                     WHERE id = ?3 AND version = ?4 AND state = 'claimed'
                     AND lease_until IS NOT NULL AND lease_until <= ?5
                     AND {FOR_OWNER} AND NOT {} AND {HAS_ROOM}",
                    links::waits("tasks")
                ),
                vec![
                    s(owner),
                    Value::Integer(until),
                    s(id),
                    Value::Integer(version),
                    Value::Integer(now),
                ],
            )
            .await?;
        if changed == 1 {
            return Ok(true);
        }
        let free = crate::lapsed(self.get_task(id).await?, version, now);
        self.lost(free, owner, now).await
    }

    async fn list_tasks(&self, state: Option<&str>) -> Result<Vec<Task>, Error> {
        let (filter, params) = match state {
            None => (String::new(), vec![]),
            Some(st) => (
                format!("WHERE {} = ?1", links::reported("tasks")),
                vec![s(st)],
            ),
        };
        let sql = links::select(&format!("{TASK}, NULL"), &filter);
        self.rows(&sql, params, task).await.map(links::gather)
    }

    async fn snapshot(&self) -> Result<Snapshot, Error> {
        self.retrying(|| async {
            let mut conn = self.db.connect()?;
            let tx = conn.transaction().await?;
            let board = match schema::check_current(&STEPS, schema_number(&tx).await?) {
                Ok(()) => Ok(read_board(&tx).await?),
                Err(e) => Err(e),
            };
            tx.commit().await?;
            Ok(board)
        })
        .await?
    }

    async fn restore(&self, board: &Snapshot, now: i64) -> Result<(), Error> {
        crate::check_board(board)?;
        // Before `migrate`, so that a database with rows is not upgraded either.
        self.retrying(|| async { check_empty(&self.db.connect()?).await })
            .await??;
        self.migrate().await?;
        let board = board.restored(now);
        self.retrying(|| async {
            let mut conn = self.db.connect()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            let filled = fill(&tx, &board).await;
            end(tx, filled).await
        })
        .await?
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
                "UPDATE tasks SET state = ?1, lease_until = NULL, updated_at = ?5
                 WHERE id = ?2 AND owner = ?3 AND version = ?4 AND state = 'claimed'
                 AND (lease_until IS NULL OR lease_until > ?5)",
                vec![
                    s(outcome),
                    s(id),
                    s(owner),
                    Value::Integer(version),
                    Value::Integer(now),
                ],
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
                 lease_until = NULL, updated_at = ?4
                 WHERE id = ?1 AND owner = ?2 AND version = ?3 AND state = 'claimed'
                 AND (lease_until IS NULL OR lease_until > ?4)",
                vec![
                    s(id),
                    s(owner),
                    Value::Integer(version),
                    Value::Integer(now),
                ],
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
                "UPDATE tasks SET assignee = ?1, state = 'open', owner = NULL,
                 version = version + 1, lease_until = NULL, updated_at = ?4
                 WHERE id = ?2 AND version = ?3 AND (state = 'open' OR (state = 'claimed'
                 AND lease_until IS NOT NULL AND lease_until <= ?4))",
                vec![
                    assignee.map_or(Value::Null, s),
                    s(id),
                    Value::Integer(expected_version),
                    Value::Integer(now),
                ],
            )
            .await?;
        Ok(changed == 1)
    }

    async fn cancel_task(&self, id: &str, expected_version: i64, now: i64) -> Result<bool, Error> {
        let changed = self
            .run(
                "UPDATE tasks SET state = 'cancelled', owner = NULL, version = version + 1,
                 lease_until = NULL, updated_at = ?3
                 WHERE id = ?1 AND version = ?2 AND (state = 'open' OR (state = 'claimed'
                 AND lease_until IS NOT NULL AND lease_until <= ?3))",
                vec![s(id), Value::Integer(expected_version), Value::Integer(now)],
            )
            .await?;
        Ok(changed == 1)
    }

    async fn reopen_task(&self, id: &str, expected_version: i64, now: i64) -> Result<bool, Error> {
        self.retrying(|| async {
            let mut conn = self.db.connect()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            let done = reopen(&tx, id, expected_version, now).await;
            end(tx, done).await
        })
        .await?
    }

    async fn set_repo_limit(&self, repo: &str, limit: Option<i64>) -> Result<(), Error> {
        crate::check_repo_limit(repo, limit)?;
        match limit {
            None => {
                self.run("DELETE FROM repo_limits WHERE repo = ?1", vec![s(repo)])
                    .await
            }
            Some(limit) => {
                self.run(
                    "INSERT INTO repo_limits (repo, max_claims) VALUES (?1, ?2)
                     ON CONFLICT (repo) DO UPDATE SET max_claims = excluded.max_claims",
                    vec![s(repo), Value::Integer(limit)],
                )
                .await
            }
        }
        .map(drop)
    }

    async fn list_repos(&self, now: i64) -> Result<Vec<Repo>, Error> {
        self.rows(
            "SELECT repo, MAX(max_claims), SUM(live) FROM (
               SELECT repo, NULL AS max_claims, CASE WHEN state = 'claimed'
                 AND (lease_until IS NULL OR lease_until > ?1) THEN 1 ELSE 0 END AS live
               FROM tasks WHERE repo IS NOT NULL AND state NOT IN ('done', 'failed', 'cancelled')
               UNION ALL SELECT repo, max_claims, 0 FROM repo_limits)
             GROUP BY repo ORDER BY repo",
            vec![Value::Integer(now)],
            repo,
        )
        .await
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
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?9 WHERE EXISTS (
                   SELECT 1 FROM tasks WHERE id = ?6 AND owner = ?7 AND version = ?8
                   AND state = 'claimed' AND (lease_until IS NULL OR lease_until > ?9))
                 ON CONFLICT (id) DO NOTHING",
                vec![
                    s(&n.id),
                    Value::Integer(n.ts),
                    s(&n.author),
                    s(&n.kind),
                    s(&n.body),
                    s(task_id),
                    s(owner),
                    Value::Integer(version),
                    Value::Integer(now),
                ],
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
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7
                 WHERE EXISTS (SELECT 1 FROM tasks WHERE id = ?6)
                 ON CONFLICT (id) DO NOTHING",
                vec![
                    s(&n.id),
                    Value::Integer(n.ts),
                    s(&n.author),
                    s(&n.kind),
                    s(&n.body),
                    s(task_id),
                    Value::Integer(now),
                ],
            )
            .await?;
        if changed == 1 || self.get_note(&n.id).await?.is_some() {
            return Ok(());
        }
        Err(crate::no_such_task(task_id))
    }

    async fn list_notes(&self, task_id: &str) -> Result<Vec<Note>, Error> {
        self.rows(
            &format!("SELECT {NOTE} FROM notes WHERE task = ?1 ORDER BY ts, id"),
            vec![s(task_id)],
            note,
        )
        .await
    }
}
