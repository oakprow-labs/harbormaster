use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

use tokio::sync::{Mutex, RwLock, RwLockReadGuard, oneshot};
use turso::transaction::{Transaction, TransactionBehavior};
use turso::{Connection, Database, Row, Statement, Value};

use crate::new_mvcc;
use crate::private;
use crate::readers::{self, Readers};
use crate::schema::{self, SCHEMA_NUMBER, Step};
use crate::{
    Blocker, Claims, Created, Error, Failure, FailureEvent, FailureFilter, Lesson, LessonFilter,
    Link, NEW_REPO, NOTE_START_CHARS, NewTask, NextFilter, NextTask, Note, NoteFilter, NoteSummary,
    Repo, RepoLimit, RestoreRows, Restored, Snapshot, SnapshotRow, Store, Task, TaskEnd, failures,
    indexes, json, links,
};

const MAX_ATTEMPTS: u32 = 8;
const FIRST_BACKOFF: Duration = Duration::from_millis(5);
/// After how many of Turso's instructions a read looks again whether its caller has gone.
/// A row takes 5 to 20.
const LOOK_EVERY: u64 = 256;
/// How long one attempt of a checkpoint on plain WAL waits for the writes before it.
const WAIT_FOR_WRITES: Duration = Duration::from_secs(5);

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
    &[
        "CREATE TABLE IF NOT EXISTS failures (
            id TEXT PRIMARY KEY,
            task TEXT NOT NULL,
            claim_version INTEGER NOT NULL,
            kind TEXT NOT NULL,
            author TEXT NOT NULL,
            ts INTEGER NOT NULL,
            start_commit TEXT NOT NULL,
            fingerprint TEXT NOT NULL,
            summary TEXT NOT NULL,
            files TEXT NOT NULL,
            parent TEXT
        )",
        "CREATE TABLE IF NOT EXISTS failure_events (
            id TEXT PRIMARY KEY,
            failure TEXT NOT NULL,
            ts INTEGER NOT NULL,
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
            times_shown INTEGER NOT NULL,
            times_failed_after INTEGER NOT NULL,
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

/// Whether the task is for the owner in `?1`, as in `crate::is_for`.
const FOR_OWNER: &str = "(assignee IS NULL OR assignee = ?1
     OR substr(?1, 1, length(assignee) + 1) = assignee || '/')";

/// Whether the task's repo has no limit or a place left at `?5`.
const HAS_ROOM: &str = "NOT EXISTS (SELECT 1 FROM repo_limits l WHERE l.repo = tasks.repo
     AND l.max_claims <= (SELECT COUNT(*) FROM tasks c WHERE c.repo = l.repo
       AND c.state = 'claimed' AND c.state NOT IN ('done', 'failed', 'cancelled')
       AND (c.lease_until IS NULL OR c.lease_until > ?5)))";

/// Whether the id in `?1` is in no link.
const NOT_IN_A_LINK: &str =
    "NOT EXISTS (SELECT 1 FROM task_blockers WHERE task = ?1 OR blocker = ?1)";

/// Whether the task's repo has room at the time in `?2`, working the full repos out once.
const NEXT_ROOM: &str = "(tasks.repo IS NULL OR tasks.repo NOT IN (SELECT l.repo FROM repo_limits l
     WHERE l.repo IS NOT NULL AND l.max_claims <= (SELECT COUNT(*) FROM tasks c WHERE c.repo = l.repo
       AND c.state = 'claimed' AND c.state NOT IN ('done', 'failed', 'cancelled')
       AND (c.lease_until IS NULL OR c.lease_until > ?2))))";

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
///
/// Turso does the work of a statement inside one poll. So a read that takes longer the
/// more the board holds runs on a thread of the store's own, and its future only waits:
/// it holds up no other task, on any runtime or none. At most half as many searches and
/// snapshots run at once as there are processors, but at least two, and the others wait
/// their turn. The same goes for lists and counts, apart from the searches. Dropping the
/// future stops the read soon.
///
/// Reads by id and writes run where they are polled, so a slow one holds up
/// its thread. Each gives way once before it begins, so a loop of them does not stop the
/// caller's timers and other tasks. No write gives way after its commit: one that is
/// dropped at that first pause stored nothing, `restore` and `migrate` too (ADR 0089).
///
/// A checkpoint and the other work of one store take turns, so it refuses none of it,
/// however slow the disk is: a write waits for it, and in MVCC mode a read does too.
/// A checkpoint runs on a thread of the store's own, so it waits for its turn, works and
/// gives the turn back whether or not its future is polled. Dropping the future ends a
/// wait for a turn, but a checkpoint that Turso has begun usually runs to its end. A store
/// makes one checkpoint at a time, and the next waits for it. If the system gives no
/// thread, a checkpoint runs on the thread that polls it and holds that thread up.
pub struct TursoStore {
    db: Database,
    conn: Connection,
    /// For what reads many notes: searches, snapshots, the newest notes and the last note
    /// of each task, whose whole body is read.
    searches: Arc<Readers>,
    /// For the other lists and counts, which must not wait for searches. Most are short.
    lists: Arc<Readers>,
    /// For checkpoints, which must wait for no read. They run one at a time, so that
    /// one which only tries for its turn is not refused by another, as at a stop, when
    /// the scheduled one has been dropped but is still at work.
    checkpoints: Arc<Readers>,
    /// A checkpoint takes it alone. Each attempt of a write shares it, and in MVCC mode
    /// each attempt of a read too, since there a checkpoint refuses every new transaction.
    /// Nothing takes it twice, and nothing keeps it through a pause between attempts.
    turns: Arc<RwLock<()>>,
    mvcc: AtomicBool,
    /// [`WAIT_FOR_WRITES`], but for tests.
    wait_for_writes: Duration,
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

async fn truncate(db: Database) -> Result<(), turso::Error> {
    let conn = db.connect()?;
    let mut rows = conn.query("PRAGMA wal_checkpoint(TRUNCATE)", ()).await?;
    if let Some(row) = rows.next().await?
        && matches!(row.get_value(0)?, Value::Integer(1))
    {
        return Err(turso::Error::Busy("checkpoint blocked".into()));
    }
    while rows.next().await?.is_some() {}
    Ok(())
}

/// Runs `work` for as long as somebody waits for `answer`.
async fn unless_gone<T, A>(
    answer: &mut oneshot::Sender<A>,
    work: impl Future<Output = T>,
) -> Option<T> {
    let mut gone = std::pin::pin!(answer.closed());
    let mut work = std::pin::pin!(work);
    std::future::poll_fn(|cx| match gone.as_mut().poll(cx) {
        Poll::Ready(()) => Poll::Ready(None),
        Poll::Pending => work.as_mut().poll(cx).map(Some),
    })
    .await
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

/// The table that a `CREATE TABLE IF NOT EXISTS ..` statement makes.
fn created_table(sql: &str) -> Option<&str> {
    let words: Vec<&str> = sql.split_whitespace().collect();
    match words[..] {
        ["CREATE", "TABLE", "IF", "NOT", "EXISTS", table, ..] => table.split('(').next(),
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

/// A row of [`NOTE`] as a list shows it. The body is cut here: Turso's `substr` ends a
/// text at U+0000, which an old note can hold.
fn summary(row: &Row) -> Result<NoteSummary, turso::Error> {
    let note = note(row)?;
    let start = |text: &str| text.chars().take(NOTE_START_CHARS).collect();
    Ok(NoteSummary {
        body_bytes: u64::try_from(note.body.len()).unwrap_or(u64::MAX),
        body_start: start(&note.body),
        id: note.id,
        ts: note.ts,
        author: start(&note.author),
        kind: start(&note.kind),
        task: note.task,
        received_at: note.received_at,
    })
}

const LAST_NOTES: &str = "SELECT n.id, n.ts, n.author, n.kind, n.body, n.task, n.received_at
     FROM tasks t
     JOIN notes n ON n.id = (
         SELECT l.id FROM notes l WHERE l.task = t.id ORDER BY l.ts DESC, l.id DESC LIMIT 1
     )";

fn newest_first(notes: &mut [NoteSummary]) {
    notes.sort_unstable_by(|a, b| (b.ts, &b.id).cmp(&(a.ts, &a.id)));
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

/// A row of `list_sql`: a task, or a link if the column of the blocker has one.
fn listed(row: &Row) -> Result<links::Listed, turso::Error> {
    let Some(id) = nullable(row.get_value(12)?, text)? else {
        return stored_task(row).map(links::Listed::Task);
    };
    let state = text(row.get_value(13)?)?;
    let task = text(row.get_value(0)?)?;
    Ok(links::Listed::Link(task, Blocker { id, state }))
}

/// What makes a task ready to be claimed or taken over by the owner in `?1` at `?2`.
fn next_ready() -> String {
    format!(
        "tasks.state NOT IN ('done', 'failed', 'cancelled')
         AND (tasks.state = 'open' OR (tasks.state = 'claimed'
           AND tasks.lease_until IS NOT NULL AND tasks.lease_until <= ?2))
         AND tasks.version < {}
         AND NOT {} AND {FOR_OWNER} AND {NEXT_ROOM}",
        i64::MAX,
        links::waits("tasks")
    )
}

/// Reads the whole first ready task, with its brief and blockers, in one statement. The id
/// is chosen in a query of its own, so its limit does not cut the blockers. Without a repo
/// filter the two selects keep the index of the unfinished tasks in use.
fn next_pick_sql(repo: Option<&str>) -> String {
    let ready = next_ready();
    let columns = "tasks.id AS id,
        CASE WHEN tasks.assignee IS NULL THEN 1 ELSE 0 END AS assignee_rank,
        CASE WHEN tasks.updated_at IS NULL THEN 0 ELSE 1 END AS updated_null,
        tasks.updated_at AS updated_at";
    let pick = match repo {
        Some(_) => format!(
            "SELECT {columns} FROM tasks WHERE {ready} AND tasks.repo = ?3
             ORDER BY assignee_rank, updated_null, updated_at, id LIMIT 1"
        ),
        None => format!(
            "SELECT id FROM (
               SELECT {columns} FROM tasks WHERE {ready} AND tasks.repo >= ''
               UNION ALL
               SELECT {columns} FROM tasks WHERE {ready} AND tasks.repo IS NULL
             ) ORDER BY assignee_rank, updated_null, updated_at, id LIMIT 1"
        ),
    };
    links::select_picked(&format!("{TASK}, brief"), &pick)
}

/// The tasks of a list and, as rows of their own, their links. It is one statement, so they
/// are from one moment. It does not ask for an order, which Turso gives far more slowly than
/// the rows, or whether a task waits, a subquery that Turso runs for every row of a `CASE`.
/// `links::assemble` does both.
fn list_sql(state: Option<&str>) -> String {
    let unfinished = links::unfinished(state);
    // The index of the unfinished tasks is by repo, and Turso seeks in it only with a
    // condition on the repo.
    let repos: &[&str] = if unfinished {
        &[" AND tasks.repo >= ''", " AND tasks.repo IS NULL"]
    } else {
        &[""]
    };
    // `CROSS JOIN` keeps the order: a few unfinished tasks find their links, and a longer
    // list is read from the links, of which there may be none.
    let joined = if unfinished {
        "tasks CROSS JOIN task_blockers k"
    } else {
        "task_blockers k CROSS JOIN tasks"
    };
    let (filter, blocker_state) = (links::filter(state, "?1"), links::blocker_state());
    let parts = repos.iter().flat_map(|repo| {
        [
            format!("SELECT {TASK}, NULL, NULL, NULL FROM tasks WHERE {filter}{repo}"),
            format!(
                "SELECT k.task, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
                   NULL, k.blocker, {blocker_state}
                 FROM {joined} ON tasks.id = k.task WHERE {filter}{repo}"
            ),
        ]
    });
    parts.collect::<Vec<_>>().join(" UNION ALL ")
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

fn failure(row: &Row) -> Result<Failure, turso::Error> {
    let files = text(row.get_value(9)?)?;
    let files = json::decode_files(&files).map_err(turso::Error::ConversionFailure)?;
    Ok(Failure {
        id: text(row.get_value(0)?)?,
        task: text(row.get_value(1)?)?,
        claim_version: int(row.get_value(2)?)?,
        kind: text(row.get_value(3)?)?,
        author: text(row.get_value(4)?)?,
        ts: int(row.get_value(5)?)?,
        start_commit: text(row.get_value(6)?)?,
        fingerprint: text(row.get_value(7)?)?,
        summary: text(row.get_value(8)?)?,
        files,
        parent: nullable(row.get_value(10)?, text)?,
    })
}

fn failure_event(row: &Row) -> Result<FailureEvent, turso::Error> {
    Ok(FailureEvent {
        id: text(row.get_value(0)?)?,
        failure: text(row.get_value(1)?)?,
        ts: int(row.get_value(2)?)?,
        what: text(row.get_value(3)?)?,
        author: text(row.get_value(4)?)?,
        result: text(row.get_value(5)?)?,
    })
}

fn lesson(row: &Row) -> Result<Lesson, turso::Error> {
    let paths = text(row.get_value(3)?)?;
    let paths = json::decode_paths(&paths).map_err(turso::Error::ConversionFailure)?;
    Ok(Lesson {
        id: text(row.get_value(0)?)?,
        failure: text(row.get_value(1)?)?,
        repo: text(row.get_value(2)?)?,
        paths,
        text: text(row.get_value(4)?)?,
        test: nullable(row.get_value(8)?, text)?,
        state: text(row.get_value(5)?)?,
        times_shown: int(row.get_value(6)?)?,
        times_failed_after: int(row.get_value(7)?)?,
    })
}

/// The values of [`FAILURE`].
fn failure_row(f: &Failure) -> Vec<Value> {
    vec![
        s(&f.id),
        s(&f.task),
        Value::Integer(f.claim_version),
        s(&f.kind),
        s(&f.author),
        Value::Integer(f.ts),
        s(&f.start_commit),
        s(&f.fingerprint),
        s(&f.summary),
        s(&json::encode_files(&f.files)),
        text_or_null(&f.parent),
    ]
}

/// The values of [`FAILURE_EVENT`].
fn failure_event_row(e: &FailureEvent) -> Vec<Value> {
    vec![
        s(&e.id),
        s(&e.failure),
        Value::Integer(e.ts),
        s(&e.what),
        s(&e.author),
        s(&e.result),
    ]
}

/// The values of [`LESSON`].
fn lesson_row(l: &Lesson) -> Vec<Value> {
    vec![
        s(&l.id),
        s(&l.failure),
        s(&l.repo),
        s(&json::encode_paths(&l.paths)),
        s(&l.text),
        s(&l.state),
        Value::Integer(l.times_shown),
        Value::Integer(l.times_failed_after),
        text_or_null(&l.test),
    ]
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
        let new = path != ":memory:" && new_mvcc::is_new(path);
        let store = Self::open_keeping_modes(path).await?;
        if new {
            let [.., wal] = new_mvcc::files(path);
            private::restrict(&wal);
        }
        Ok(store)
    }

    /// [`open`](Self::open) without changing the mode of a log, for the making of an MVCC
    /// database: its log may still turn out to be in use.
    pub(crate) async fn open_keeping_modes(path: &str) -> Result<Self, Error> {
        panic_as_corrupt(Self::build(path))
            .await
            .map_err(|e| cannot_open(path, &e))
    }

    async fn build(path: &str) -> Result<Self, turso::Error> {
        if path != ":memory:" {
            let [database, ..] = new_mvcc::files(path);
            private::create(&database);
        }
        Self::from_builder(turso::Builder::new_local(path)).await
    }

    async fn from_builder(builder: turso::Builder) -> Result<Self, turso::Error> {
        let db = builder.build().await?;
        let conn = db.connect()?;
        let mode = fetch(&conn, "PRAGMA journal_mode", vec![], |r| {
            text(r.get_value(0)?)
        })
        .await?;
        Ok(Self {
            db,
            conn,
            searches: Readers::new(),
            lists: Readers::new(),
            checkpoints: Readers::one_at_a_time(),
            turns: Arc::default(),
            mvcc: AtomicBool::new(mode.iter().any(|m| m == "mvcc")),
            wait_for_writes: WAIT_FOR_WRITES,
        })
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
    /// that is already there is filled in place, under the lock that keeps two programs from
    /// filling it at once. If there is no database at `path` but one of its logs holds data,
    /// it gives `Error::Config`.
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
        let [_, log, _, wal] = new_mvcc::files(path);
        let mode = store.journal_mode().await?;
        if mode != "mvcc" {
            if existed {
                return Err(Error::Config(format!(
                    "{path} was created without MVCC (journal mode {mode:?}); it is never switched"
                )));
            }
            store.journal_mode_set("mvcc").await?;
        }
        // Not sooner: until the mode is set, the log may turn out to be in use.
        // A database without a board is new, or the start that made it was cut off.
        if matches!(store.count_board(0).await, Ok(None)) {
            private::restrict(&log);
            private::restrict(&wal);
        }
        Ok(store)
    }

    pub(crate) async fn count_board(&self, at_most: i64) -> Result<Option<(i64, i64)>, Error> {
        self.retrying(|| count_board(&self.conn, at_most)).await
    }

    async fn journal_mode(&self) -> Result<String, Error> {
        self.pragma("PRAGMA journal_mode").await
    }

    pub(crate) async fn journal_mode_set(&self, mode: &str) -> Result<(), Error> {
        let got = self
            .pragma(&format!("PRAGMA journal_mode = '{mode}'"))
            .await?;
        self.mvcc.store(got == "mvcc", Ordering::Relaxed);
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

    fn is_mvcc(&self) -> bool {
        self.mvcc.load(Ordering::Relaxed)
    }

    /// [`retrying`](Self::retrying) for a read that runs where it is polled. In MVCC mode
    /// each attempt waits for a checkpoint to end.
    async fn reading<T, F, Fut>(&self, mut op: F) -> Result<T, Error>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, turso::Error>>,
    {
        self.retrying(|| {
            let attempt = op();
            async {
                let _turn = self.read_turn().await;
                attempt.await
            }
        })
        .await
    }

    async fn read_turn(&self) -> Option<RwLockReadGuard<'_, ()>> {
        if self.is_mvcc() {
            Some(self.turns.read().await)
        } else {
            None
        }
    }

    /// One attempt of a checkpoint, with its turn, on a thread of the store's own. A
    /// future of the caller's that waited for the turn could be given it and then not be
    /// polled, while its task waits for a write that needs it, for ever.
    ///
    /// On plain WAL it waits for the writes in progress, and those that come meanwhile
    /// wait behind it. The wait has a limit, since a write future that has its turn can be
    /// left unpolled too. In MVCC mode it only tries, since a search or a backup holds a
    /// turn for as long as it takes, and everybody would wait behind a waiting checkpoint.
    async fn checkpoint_attempt(&self) -> Result<(), turso::Error> {
        let (mut answer, answered) = oneshot::channel();
        let db = self.db.clone();
        let turns = Arc::clone(&self.turns);
        let wait = (!self.is_mvcc()).then_some(self.wait_for_writes);
        self.checkpoints.run(Box::new(move || {
            let turn = match (turns.try_write(), wait) {
                (Ok(turn), _) => Some(turn),
                (Err(_), Some(wait)) => {
                    let deadline = Instant::now() + wait;
                    readers::block_until(deadline, unless_gone(&mut answer, turns.write()))
                        .flatten()
                }
                (Err(_), None) => None,
            };
            let out = match turn {
                Some(_) => readers::block_on(unless_gone(&mut answer, truncate(db))),
                None => Some(Err(turso::Error::Busy("the checkpoint got no turn".into()))),
            };
            // The turn is given back before the answer is.
            drop(turn);
            if let Some(out) = out {
                drop(answer.send(out));
            }
        }));
        answered.await.unwrap_or_else(|_| {
            Err(turso::Error::Error(
                "the database panicked in a checkpoint".into(),
            ))
        })
    }

    /// [`retrying`](Self::retrying) for a write. It gives way first, before it takes a
    /// connection or a lock and before anything is stored: Turso does a whole write, its
    /// flush to the disk too, in one poll, so a loop of writes would never give way. It
    /// never gives way after the commit, where a caller who drops it would not learn
    /// that it was stored (ADR 0089).
    async fn writing<T, F, Fut>(&self, mut op: F) -> Result<T, Error>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, turso::Error>>,
    {
        tokio::task::yield_now().await;
        self.retrying(|| {
            let attempt = op();
            async {
                let _turn = self.turns.read().await;
                attempt.await
            }
        })
        .await
    }

    /// Folds the WAL into the database file and truncates it (ADR 0002, point 4). It
    /// gives way first, so that a loop of checkpoints holds up no other task. On plain WAL
    /// it waits for the writes of this store that are in progress, at most 5 seconds at
    /// each of its 8 attempts, so about 40 seconds in all before it fails with
    /// [`Error::Busy`]. It also waits for a checkpoint of this store that is at work, for
    /// as long as that takes. In MVCC mode it fails with that if reads or writes of this store are
    /// at work at every attempt.
    pub async fn checkpoint(&self) -> Result<(), Error> {
        tokio::task::yield_now().await;
        self.retrying(|| self.checkpoint_attempt()).await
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
        self.rows_on(
            &self.searches,
            &format!(
                "SELECT {NOTE} FROM notes
                 WHERE lower(body) LIKE lower(?1) ESCAPE '\\' ORDER BY ts, id"
            ),
            vec![s(pattern)],
            note,
        )
        .await
    }

    /// Reads by a key, which is short however big the board is, so it is done here.
    async fn look_up<T>(
        &self,
        sql: &str,
        params: Vec<Value>,
        read: fn(&Row) -> Result<T, turso::Error>,
    ) -> Result<Vec<T>, Error> {
        self.reading(|| async {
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
             WHERE repo = ?1 AND state = 'claimed' AND state NOT IN ('done', 'failed', 'cancelled')
             AND (lease_until IS NULL OR lease_until > ?2)";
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

    /// [`Store::get_note`] without giving way, for a write that reads after it has run.
    async fn note_by_id(&self, id: &str) -> Result<Option<Note>, Error> {
        let rows = self
            .look_up(
                &format!("SELECT {NOTE} FROM notes WHERE id = ?1"),
                vec![s(id)],
                note,
            )
            .await?;
        Ok(rows.into_iter().next())
    }

    /// The first ready task for `owner`, with its brief and blockers, in one read.
    async fn pick_next_task(
        &self,
        owner: &str,
        filter: &NextFilter,
        now: i64,
    ) -> Result<Option<Task>, Error> {
        let mut params = vec![s(owner), Value::Integer(now)];
        if let Some(repo) = &filter.repo {
            params.push(s(repo));
        }
        let sql = next_pick_sql(filter.repo.as_deref());
        let rows = self.rows(&sql, params, task).await?;
        Ok(links::gather(rows).into_iter().next())
    }

    /// [`Store::get_task`] without giving way, for a write that reads after it has run.
    async fn task_by_id(&self, id: &str) -> Result<Option<Task>, Error> {
        let sql = links::select(&format!("{TASK}, brief"), "WHERE id = ?1");
        let rows = self.look_up(&sql, vec![s(id)], task).await?;
        Ok(links::gather(rows).into_iter().next())
    }

    /// [`Store::get_failure`] without giving way, for a write that reads after it has run.
    async fn failure_by_id(&self, id: &str) -> Result<Option<Failure>, Error> {
        let sql = format!("SELECT {FAILURE} FROM failures WHERE id = ?1");
        let rows = self.look_up(&sql, vec![s(id)], failure).await?;
        Ok(rows.into_iter().next())
    }

    /// [`Store::get_failure_event`] without giving way, for a write that reads after it has
    /// run.
    async fn failure_event_by_id(&self, id: &str) -> Result<Option<FailureEvent>, Error> {
        let sql = format!("SELECT {FAILURE_EVENT} FROM failure_events WHERE id = ?1");
        let rows = self.look_up(&sql, vec![s(id)], failure_event).await?;
        Ok(rows.into_iter().next())
    }

    /// [`Store::get_lesson`] without giving way, for a write that reads after it has run.
    async fn lesson_by_id(&self, id: &str) -> Result<Option<Lesson>, Error> {
        let sql = format!("SELECT {LESSON} FROM lessons WHERE id = ?1");
        let rows = self.look_up(&sql, vec![s(id)], lesson).await?;
        Ok(rows.into_iter().next())
    }

    /// Reads a list or a count, which can grow with the board, so not on the caller's thread.
    pub(crate) async fn rows<T: Send + 'static>(
        &self,
        sql: &str,
        params: Vec<Value>,
        read: fn(&Row) -> Result<T, turso::Error>,
    ) -> Result<Vec<T>, Error> {
        self.rows_on(&self.lists, sql, params, read).await
    }

    async fn rows_on<T: Send + 'static>(
        &self,
        readers: &Arc<Readers>,
        sql: &str,
        params: Vec<Value>,
        read: fn(&Row) -> Result<T, turso::Error>,
    ) -> Result<Vec<T>, Error> {
        self.retrying(|| {
            let (sql, params) = (sql.to_owned(), params.clone());
            self.aside(readers, async move |conn| {
                fetch(&conn, &sql, params, read).await
            })
        })
        .await
    }

    /// Runs `read` on a thread of `readers`, with a connection of its own. If the returned
    /// future is dropped, the read stops and closes the connection.
    async fn aside<T, F>(
        &self,
        readers: &Arc<Readers>,
        read: impl FnOnce(Connection) -> F + Send + 'static,
    ) -> Result<T, turso::Error>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, turso::Error>>,
    {
        let (answer, answered) = oneshot::channel();
        let caller = Arc::new(());
        let waits = Arc::downgrade(&caller);
        let db = self.db.clone();
        // Taken here and not on the reader's thread, which may be the caller's own. The
        // read gives it back, also if its caller has gone.
        let turn = match self.is_mvcc() {
            true => Some(Arc::clone(&self.turns).read_owned().await),
            false => None,
        };
        readers.run(Box::new(move || {
            let gone = move || waits.strong_count() == 0;
            if gone() {
                return;
            }
            // The connection and the database are let go before the answer is given.
            let out = readers::block_on(async move {
                let _turn = turn;
                let conn = db.connect()?;
                conn.set_progress_handler(LOOK_EVERY, Some(gone))?;
                read(conn).await
            });
            drop(answer.send(out));
        }));
        let out = answered.await;
        drop(caller);
        out.unwrap_or_else(|_| {
            Err(turso::Error::Error(
                "the database panicked in a read".into(),
            ))
        })
    }

    pub(crate) async fn schema_number(&self) -> Result<i64, Error> {
        self.reading(|| async { schema_number(&self.db.connect()?).await })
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
            if let Err(failed) = self.run(sql, vec![]).await
                && !self.was_done_meanwhile(sql, &failed).await?
            {
                return Err(failed);
            }
        }
        // A newer build may have upgraded the database in the meantime.
        schema::missing(steps, self.schema_number().await?).map(drop)
    }

    /// Also for a database that has the number already: an index is no step (ADR 0151).
    async fn add_indexes(&self) -> Result<(), Error> {
        for (table, name, sql) in indexes("task, ts DESC, id DESC") {
            if !self.has_table(table).await? || self.has_index(name).await? {
                continue;
            }
            if let Err(failed) = self.run(&sql, vec![]).await
                // Another store may have made it in the meantime.
                && !self.has_index(name).await?
            {
                return Err(failed);
            }
        }
        Ok(())
    }

    async fn has_table(&self, table: &str) -> Result<bool, Error> {
        let sql = "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1";
        let rows = self.look_up(sql, vec![s(table)], |_| Ok(())).await?;
        Ok(!rows.is_empty())
    }

    async fn has_index(&self, name: &str) -> Result<bool, Error> {
        let sql = "SELECT 1 FROM sqlite_schema WHERE type = 'index' AND name = ?1";
        let rows = self.look_up(sql, vec![s(name)], |_| Ok(())).await?;
        Ok(!rows.is_empty())
    }

    async fn columns(&self, table: &str) -> Result<Vec<String>, Error> {
        self.look_up(&format!("PRAGMA table_info({table})"), vec![], |r| {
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

    /// Whether another store has done what `sql` does, so that its failure does not matter.
    async fn was_done_meanwhile(&self, sql: &str, failed: &Error) -> Result<bool, Error> {
        let Some(table) = created_table(sql) else {
            return self.has_its_column(sql).await;
        };
        // A table that was there all along also meets a busy file, which must stay busy.
        if matches!(failed, Error::Busy { .. }) {
            return Ok(false);
        }
        self.reading(|| async { table_exists(&self.db.connect()?, table).await })
            .await
    }

    pub(crate) async fn run(&self, sql: &str, params: Vec<Value>) -> Result<u64, Error> {
        self.writing(|| self.conn.execute(sql, params.clone()))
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

/// Writes the failure in the transaction that changes its task. If the id is taken, as by a
/// task that was deleted by hand and made again, it gets a number.
async fn record(conn: &Connection, failure: Option<Failure>) -> Result<(), turso::Error> {
    let Some(mut f) = failure else { return Ok(()) };
    let sql = format!(
        "INSERT INTO failures ({FAILURE})
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT (id) DO NOTHING"
    );
    let id = f.id.clone();
    let mut n = 1;
    while conn.execute(&sql, failure_row(&f)).await? == 0 {
        n += 1;
        f.id = format!("{id}-{n}");
    }
    Ok(())
}

/// The owner of the claim at `version`. `None` if the task has no such claim.
async fn claim_owner(
    conn: &Connection,
    id: &str,
    version: i64,
) -> Result<Option<String>, turso::Error> {
    let sql = "SELECT owner FROM tasks WHERE id = ?1 AND version = ?2 AND state = 'claimed'";
    let key = vec![s(id), Value::Integer(version)];
    let mut owners = fetch(conn, sql, key, |r| nullable(r.get_value(0)?, text)).await?;
    Ok(owners.pop().map(Option::unwrap_or_default))
}

/// Finishes a claim as `failed`, with its record.
async fn fail(conn: &Connection, id: &str, owner: &str, version: i64, now: i64) -> Work<bool> {
    let sql = "UPDATE tasks SET state = 'failed', lease_until = NULL, updated_at = ?4
         WHERE id = ?1 AND owner = ?2 AND version = ?3 AND state = 'claimed'
         AND (lease_until IS NULL OR lease_until > ?4)";
    let params = vec![
        s(id),
        s(owner),
        Value::Integer(version),
        Value::Integer(now),
    ];
    if conn.execute(sql, params).await? != 1 {
        return Ok(Ok(false));
    }
    record(conn, failures::failed(id, version, owner, now)).await?;
    Ok(Ok(true))
}

/// Takes over an expired claim. The failure of the claim that ran out is written in the
/// same transaction.
async fn reclaim(
    conn: &Connection,
    id: &str,
    owner: &str,
    version: i64,
    now: i64,
    until: i64,
) -> Work<bool> {
    let old = claim_owner(conn, id, version).await?;
    let sql = format!(
        "UPDATE tasks SET owner = ?1, version = version + 1, lease_until = ?2,
         updated_at = ?5
         WHERE id = ?3 AND version = ?4 AND state = 'claimed'
         AND lease_until IS NOT NULL AND lease_until <= ?5
         AND {FOR_OWNER} AND NOT {} AND {HAS_ROOM}",
        links::waits("tasks")
    );
    let params = vec![
        s(owner),
        Value::Integer(until),
        s(id),
        Value::Integer(version),
        Value::Integer(now),
    ];
    if conn.execute(&sql, params).await? != 1 {
        return Ok(Ok(false));
    }
    if let Some(old) = old {
        record(conn, failures::lapsed(id, version, &old, now)).await?;
    }
    Ok(Ok(true))
}

/// Assigns an open task or an ended claim. An ended claim that is taken over writes its
/// failure in the same transaction.
async fn assign(
    conn: &Connection,
    id: &str,
    assignee: Option<&str>,
    expected_version: i64,
    now: i64,
) -> Work<bool> {
    let old = claim_owner(conn, id, expected_version).await?;
    let sql = "UPDATE tasks SET assignee = ?1, state = 'open', owner = NULL,
         version = version + 1, lease_until = NULL, updated_at = ?4
         WHERE id = ?2 AND version = ?3 AND (state = 'open' OR (state = 'claimed'
         AND lease_until IS NOT NULL AND lease_until <= ?4))";
    let params = vec![
        assignee.map_or(Value::Null, s),
        s(id),
        Value::Integer(expected_version),
        Value::Integer(now),
    ];
    if conn.execute(sql, params).await? != 1 {
        return Ok(Ok(false));
    }
    if let Some(old) = old {
        record(conn, failures::lapsed(id, expected_version, &old, now)).await?;
    }
    Ok(Ok(true))
}

/// Cancels an open task or an ended claim. An ended claim that is taken over writes its
/// failure in the same transaction.
async fn cancel(conn: &Connection, id: &str, expected_version: i64, now: i64) -> Work<bool> {
    let old = claim_owner(conn, id, expected_version).await?;
    let sql = "UPDATE tasks SET state = 'cancelled', owner = NULL, version = version + 1,
         lease_until = NULL, updated_at = ?3
         WHERE id = ?1 AND version = ?2 AND (state = 'open' OR (state = 'claimed'
         AND lease_until IS NOT NULL AND lease_until <= ?3))";
    let params = vec![s(id), Value::Integer(expected_version), Value::Integer(now)];
    if conn.execute(sql, params).await? != 1 {
        return Ok(Ok(false));
    }
    if let Some(old) = old {
        record(conn, failures::lapsed(id, expected_version, &old, now)).await?;
    }
    Ok(Ok(true))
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

/// See [`Db::count_board`](crate::Db::count_board).
async fn count_board(conn: &Connection, at_most: i64) -> Result<Option<(i64, i64)>, turso::Error> {
    let mut counts = [None; 2];
    for (table, rows) in ["tasks", "notes"].into_iter().zip(&mut counts) {
        if table_exists(conn, table).await? {
            let sql = format!("SELECT COUNT(*) FROM (SELECT 1 FROM {table} LIMIT ?1)");
            let params = vec![Value::Integer(at_most.max(0))];
            let found = fetch(conn, &sql, params, |r| int(r.get_value(0)?)).await?;
            *rows = Some(found.first().copied().unwrap_or(0));
        }
    }
    Ok(match counts {
        [None, None] => None,
        [tasks, notes] => Some((tasks.unwrap_or(0), notes.unwrap_or(0))),
    })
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
    let failures = count(conn, "failures").await?;
    let events = count(conn, "failure_events").await?;
    let lessons = count(conn, "lessons").await?;
    Ok(crate::check_empty([
        tasks, notes, limits, links, ends, failures, events, lessons,
    ]))
}

/// What reads the links, in the order of a board.
const LINKS: &str = "SELECT task, blocker FROM task_blockers ORDER BY task, blocker";

/// What reads every table but `tasks` and `task_blockers`, in the order of a board.
fn other_rows() -> [String; 6] {
    [
        format!("SELECT {NOTE} FROM notes ORDER BY ts, id"),
        "SELECT repo, max_claims FROM repo_limits ORDER BY repo".into(),
        "SELECT task, version, state, owner, ended_at FROM task_ends ORDER BY task, version".into(),
        format!("SELECT {FAILURE} FROM failures ORDER BY id"),
        format!(
            "SELECT {FAILURE_EVENT} FROM failure_events
             ORDER BY failure, ts, what, author, result, id"
        ),
        format!("SELECT {LESSON} FROM lessons ORDER BY id"),
    ]
}

async fn read_board(conn: &Connection) -> Result<Snapshot, turso::Error> {
    let tasks = format!("SELECT {TASK}, brief FROM tasks ORDER BY id");
    let [notes, limits, ends, failures, events, lessons] = other_rows();
    Ok(Snapshot {
        tasks: fetch(conn, &tasks, vec![], stored_task).await?,
        notes: fetch(conn, &notes, vec![], note).await?,
        repo_limits: fetch(conn, &limits, vec![], repo_limit).await?,
        links: fetch(conn, LINKS, vec![], link).await?,
        task_ends: fetch(conn, &ends, vec![], task_end).await?,
        failures: fetch(conn, &failures, vec![], failure).await?,
        failure_events: fetch(conn, &events, vec![], failure_event).await?,
        lessons: fetch(conn, &lessons, vec![], lesson).await?,
    })
}

type Take<'a> = &'a mut (dyn FnMut(SnapshotRow) -> Result<(), Error> + Send);

type ReadRow = fn(&Row) -> Result<SnapshotRow, turso::Error>;

/// Gives `take` each row of the board in turn, until it gives an error.
async fn each_row(conn: &Connection, take: Take<'_>) -> Work<()> {
    // Apart from the tasks: a join would read and sort a brief once for each blocker.
    let mut blockers = links::by_task(fetch(conn, LINKS, vec![], link).await?);
    let sql = format!("SELECT {TASK}, brief FROM tasks ORDER BY id");
    let mut rows = conn.query(&sql, ()).await?;
    while let Some(row) = rows.next().await? {
        let task = stored_task(&row)?;
        let blocked_by = blockers.remove(&task.id).unwrap_or_default();
        if let Err(e) = take(SnapshotRow::Task { task, blocked_by }) {
            return Ok(Err(e));
        }
    }
    let read: [ReadRow; 6] = [
        |r| note(r).map(SnapshotRow::Note),
        |r| repo_limit(r).map(SnapshotRow::RepoLimit),
        |r| task_end(r).map(SnapshotRow::TaskEnd),
        |r| failure(r).map(SnapshotRow::Failure),
        |r| failure_event(r).map(SnapshotRow::FailureEvent),
        |r| lesson(r).map(SnapshotRow::Lesson),
    ];
    for (sql, read) in other_rows().iter().zip(read) {
        let mut rows = conn.query(sql, ()).await?;
        while let Some(row) = rows.next().await? {
            if let Err(e) = take(read(&row)?) {
                return Ok(Err(e));
            }
        }
    }
    Ok(Ok(()))
}

/// The statements that write the rows of a board.
struct Inserts {
    task: Statement,
    link: Statement,
    note: Statement,
    repo_limit: Statement,
    task_end: Statement,
    failure: Statement,
    failure_event: Statement,
    lesson: Statement,
}

impl Inserts {
    async fn new(conn: &Connection) -> Result<Self, turso::Error> {
        let task = format!(
            "INSERT INTO tasks ({TASK}, brief)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
        );
        let note = format!("INSERT INTO notes ({NOTE}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)");
        let task_end = "INSERT INTO task_ends (task, version, state, owner, ended_at)
             VALUES (?1, ?2, ?3, ?4, ?5)";
        let failure = format!(
            "INSERT INTO failures ({FAILURE})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"
        );
        let event =
            format!("INSERT INTO failure_events ({FAILURE_EVENT}) VALUES (?1, ?2, ?3, ?4, ?5, ?6)");
        let lesson =
            format!("INSERT INTO lessons ({LESSON}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)");
        Ok(Self {
            task: conn.prepare(task).await?,
            link: conn
                .prepare("INSERT INTO task_blockers (task, blocker) VALUES (?1, ?2)")
                .await?,
            note: conn.prepare(note).await?,
            repo_limit: conn
                .prepare("INSERT INTO repo_limits (repo, max_claims) VALUES (?1, ?2)")
                .await?,
            task_end: conn.prepare(task_end).await?,
            failure: conn.prepare(failure).await?,
            failure_event: conn.prepare(event).await?,
            lesson: conn.prepare(lesson).await?,
        })
    }

    async fn row(&mut self, row: &SnapshotRow) -> Result<(), turso::Error> {
        match row {
            SnapshotRow::Task { task, blocked_by } => {
                self.task(task).await?;
                for blocker in blocked_by {
                    self.link(&task.id, blocker).await?;
                }
                Ok(())
            }
            SnapshotRow::Note(n) => self.note(n).await,
            SnapshotRow::RepoLimit(l) => self.repo_limit(l).await,
            SnapshotRow::TaskEnd(e) => self.task_end(e).await,
            SnapshotRow::Failure(f) => self.failure.execute(failure_row(f)).await.map(drop),
            SnapshotRow::FailureEvent(e) => {
                let row = failure_event_row(e);
                self.failure_event.execute(row).await.map(drop)
            }
            SnapshotRow::Lesson(l) => self.lesson.execute(lesson_row(l)).await.map(drop),
        }
    }

    async fn task(&mut self, t: &Task) -> Result<(), turso::Error> {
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
        self.task.execute(row).await.map(drop)
    }

    async fn link(&mut self, task: &str, blocker: &str) -> Result<(), turso::Error> {
        self.link.execute(vec![s(task), s(blocker)]).await.map(drop)
    }

    async fn note(&mut self, n: &Note) -> Result<(), turso::Error> {
        let row = vec![
            s(&n.id),
            Value::Integer(n.ts),
            s(&n.author),
            s(&n.kind),
            s(&n.body),
            text_or_null(&n.task),
            int_or_null(n.received_at),
        ];
        self.note.execute(row).await.map(drop)
    }

    async fn repo_limit(&mut self, l: &RepoLimit) -> Result<(), turso::Error> {
        let row = vec![s(&l.repo), Value::Integer(l.max_claims)];
        self.repo_limit.execute(row).await.map(drop)
    }

    async fn task_end(&mut self, e: &TaskEnd) -> Result<(), turso::Error> {
        let row = vec![
            s(&e.task),
            Value::Integer(e.version),
            s(&e.state),
            text_or_null(&e.owner),
            int_or_null(e.ended_at),
        ];
        self.task_end.execute(row).await.map(drop)
    }
}

async fn write_board(conn: &Connection, board: &Snapshot) -> Result<(), turso::Error> {
    let mut insert = Inserts::new(conn).await?;
    for t in &board.tasks {
        insert.task(t).await?;
    }
    for n in &board.notes {
        insert.note(n).await?;
    }
    for l in &board.repo_limits {
        insert.repo_limit(l).await?;
    }
    for l in &board.links {
        insert.link(&l.task, &l.blocker).await?;
    }
    for e in &board.task_ends {
        insert.task_end(e).await?;
    }
    for f in &board.failures {
        insert.failure.execute(failure_row(f)).await?;
    }
    for e in &board.failure_events {
        insert.failure_event.execute(failure_event_row(e)).await?;
    }
    for l in &board.lessons {
        insert.lesson.execute(lesson_row(l)).await?;
    }
    Ok(())
}

/// `fill` with rows that are read one at a time.
async fn fill_rows(conn: &Connection, rows: &mut Restored<'_>) -> Work<()> {
    if let Err(e) = check_empty(conn).await? {
        return Ok(Err(e));
    }
    if let Err(e) = rows.rewind() {
        return Ok(Err(e));
    }
    let mut insert = Inserts::new(conn).await?;
    loop {
        match rows.next() {
            Ok(Some(row)) => insert.row(&row).await?,
            Ok(None) => break,
            Err(e) => return Ok(Err(e)),
        }
    }
    drop(insert);
    if let Err(e) = rows.rewind() {
        return Ok(Err(e));
    }
    let same = each_row(conn, &mut |stored| rows.expect(Some(&stored))).await?;
    Ok(same.and_then(|()| rows.expect(None)))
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
        self.upgrade(&STEPS).await?;
        self.add_indexes().await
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
        tokio::task::yield_now().await;
        self.note_by_id(id).await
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
        // `instr` has no limit on the keyword's length and reads past U+0000, unlike LIKE.
        self.rows_on(
            &self.searches,
            &format!(
                "SELECT {NOTE} FROM notes
                 WHERE instr(lower(body), lower(?1)) > 0 ORDER BY ts, id"
            ),
            vec![s(keyword)],
            note,
        )
        .await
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
            .writing(|| async {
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
                let stored = self.task_by_id(&new.id).await?;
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
        tokio::task::yield_now().await;
        self.task_by_id(id).await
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
        let free = crate::claimable(self.task_by_id(id).await?, expected_version);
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
            .writing(|| async {
                let mut conn = self.db.connect()?;
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .await?;
                let done = reclaim(&tx, id, owner, version, now, until).await;
                end(tx, done).await
            })
            .await??;
        if changed {
            return Ok(true);
        }
        let free = crate::lapsed(self.task_by_id(id).await?, version, now);
        self.lost(free, owner, now).await
    }

    async fn list_tasks(&self, state: Option<&str>) -> Result<Vec<Task>, Error> {
        let params = state.map(s).into_iter().collect();
        let rows = self.rows(&list_sql(state), params, listed).await?;
        Ok(links::assemble(rows))
    }

    async fn snapshot(&self) -> Result<Snapshot, Error> {
        self.retrying(|| {
            self.aside(&self.searches, async |mut conn| {
                let tx = conn.transaction().await?;
                let board = match schema::check_current(&STEPS, schema_number(&tx).await?) {
                    Ok(()) => Ok(read_board(&tx).await?),
                    Err(e) => Err(e),
                };
                tx.commit().await?;
                Ok(board)
            })
        })
        .await?
    }

    async fn snapshot_rows(
        &self,
        take: impl FnMut(SnapshotRow) -> Result<(), Error> + Send + 'static,
    ) -> Result<(), Error> {
        // The next attempt needs `take` too, but only if it has had no row.
        let take = Arc::new(Mutex::new((take, false)));
        self.retrying(|| {
            let take = Arc::clone(&take);
            self.aside(&self.searches, async move |mut conn| {
                let tx = conn.transaction().await?;
                if let Err(e) = schema::check_current(&STEPS, schema_number(&tx).await?) {
                    return Ok(Err(e));
                }
                let mut take = take.lock().await;
                let (take, started) = &mut *take;
                let read = each_row(&tx, &mut |row| {
                    *started = true;
                    take(row)
                })
                .await;
                match read {
                    Err(e) if *started => Ok(Err(backend(e))),
                    read => read,
                }
            })
        })
        .await?
    }

    async fn restore(&self, board: &Snapshot, now: i64) -> Result<(), Error> {
        crate::check_board(board)?;
        // Before `migrate`, so that a database with rows is not upgraded either.
        self.reading(|| async { check_empty(&self.db.connect()?).await })
            .await??;
        self.migrate().await?;
        let board = board.restored(now);
        self.writing(|| async {
            let mut conn = self.db.connect()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            let filled = fill(&tx, &board).await;
            end(tx, filled).await
        })
        .await?
    }

    async fn restore_rows(&self, rows: &mut dyn RestoreRows, now: i64) -> Result<(), Error> {
        let rows = Mutex::new(Restored::checked(rows, now)?);
        // Before `migrate`, so that a database with rows is not upgraded either.
        self.reading(|| async { check_empty(&self.db.connect()?).await })
            .await??;
        self.migrate().await?;
        self.writing(|| async {
            let mut conn = self.db.connect()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            let filled = fill_rows(&tx, &mut *rows.lock().await).await;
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
        if outcome == "failed" {
            return self
                .writing(|| async {
                    let mut conn = self.db.connect()?;
                    let tx = conn
                        .transaction_with_behavior(TransactionBehavior::Immediate)
                        .await?;
                    let done = fail(&tx, id, owner, version, now).await;
                    end(tx, done).await
                })
                .await?;
        }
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
        self.writing(|| async {
            let mut conn = self.db.connect()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            let done = assign(&tx, id, assignee, expected_version, now).await;
            end(tx, done).await
        })
        .await?
    }

    async fn cancel_task(&self, id: &str, expected_version: i64, now: i64) -> Result<bool, Error> {
        self.writing(|| async {
            let mut conn = self.db.connect()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            let done = cancel(&tx, id, expected_version, now).await;
            end(tx, done).await
        })
        .await?
    }

    async fn reopen_task(&self, id: &str, expected_version: i64, now: i64) -> Result<bool, Error> {
        self.writing(|| async {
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
               FROM tasks WHERE repo >= '' AND state NOT IN ('done', 'failed', 'cancelled')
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
        Ok(changed == 1 || self.note_by_id(&n.id).await?.is_some())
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
        if changed == 1 || self.note_by_id(&n.id).await?.is_some() {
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

    /// The ids are picked first: a sort of whole rows would copy every body, which takes
    /// several times as long as to read them all. It reads every note, so it runs with
    /// the searches, and no list waits for it.
    async fn list_recent_notes(&self, filter: &NoteFilter) -> Result<Vec<NoteSummary>, Error> {
        let (newest, texts, limit) = crate::recent_notes(filter, "")?;
        let mut params: Vec<_> = texts.into_iter().map(s).collect();
        params.push(Value::Integer(limit));
        let sql = format!("SELECT {NOTE} FROM notes WHERE id IN (SELECT id FROM notes{newest})");
        let mut notes = self.rows_on(&self.searches, &sql, params, summary).await?;
        newest_first(&mut notes);
        Ok(notes)
    }

    /// The index finds the last note of each task. An `ORDER BY` would hold the whole body
    /// of each. All of these are read for their lengths, so it runs with the searches.
    async fn list_last_notes(&self) -> Result<Vec<NoteSummary>, Error> {
        let mut notes = self
            .rows_on(&self.searches, LAST_NOTES, vec![], summary)
            .await?;
        newest_first(&mut notes);
        Ok(notes)
    }

    async fn insert_failure(&self, f: &Failure) -> Result<(), Error> {
        failures::check_new_failure(f)?;
        let sql = format!(
            "INSERT INTO failures ({FAILURE})
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11
             WHERE EXISTS (SELECT 1 FROM tasks WHERE id = ?2)
               AND (?11 IS NULL OR EXISTS (SELECT 1 FROM failures WHERE id = ?11))
             ON CONFLICT (id) DO NOTHING"
        );
        if self.run(&sql, failure_row(f)).await? == 1 {
            return Ok(());
        }
        let stored = self.failure_by_id(&f.id).await?;
        if stored.is_none() && self.task_by_id(&f.task).await?.is_none() {
            return Err(crate::no_such_task(&f.task));
        }
        let parent = f.parent.as_deref().unwrap_or_default();
        failures::not_written("failure", stored, |s| s.differs(f), parent)
    }

    async fn get_failure(&self, id: &str) -> Result<Option<Failure>, Error> {
        tokio::task::yield_now().await;
        self.failure_by_id(id).await
    }

    /// Runs with the searches, as [`Store::list_recent_notes`] does.
    async fn list_recent_failures(&self, filter: &FailureFilter) -> Result<Vec<Failure>, Error> {
        let (newest, texts, limit) = crate::recent_failures(filter, "")?;
        let mut params: Vec<_> = texts.into_iter().map(s).collect();
        params.push(Value::Integer(limit));
        let sql =
            format!("SELECT {FAILURE} FROM failures WHERE id IN (SELECT id FROM failures{newest})");
        let mut failures = self.rows_on(&self.searches, &sql, params, failure).await?;
        failures.sort_unstable_by(|a, b| (b.ts, &b.id).cmp(&(a.ts, &a.id)));
        Ok(failures)
    }

    async fn list_failures(&self) -> Result<Vec<Failure>, Error> {
        let sql = format!("SELECT {FAILURE} FROM failures ORDER BY id");
        self.rows(&sql, vec![], failure).await
    }

    async fn insert_failure_event(&self, e: &FailureEvent) -> Result<(), Error> {
        crate::check_failure_event(e)?;
        let sql = format!(
            "INSERT INTO failure_events ({FAILURE_EVENT})
             SELECT ?1, ?2, ?3, ?4, ?5, ?6
             WHERE EXISTS (SELECT 1 FROM failures WHERE id = ?2)
             ON CONFLICT (id) DO NOTHING"
        );
        if self.run(&sql, failure_event_row(e)).await? == 1 {
            return Ok(());
        }
        let stored = self.failure_event_by_id(&e.id).await?;
        failures::not_written("event", stored, |s| s.differs(e), &e.failure)
    }

    async fn get_failure_event(&self, id: &str) -> Result<Option<FailureEvent>, Error> {
        tokio::task::yield_now().await;
        self.failure_event_by_id(id).await
    }

    async fn list_failure_events(&self, failure: &str) -> Result<Vec<FailureEvent>, Error> {
        let sql = format!(
            "SELECT {FAILURE_EVENT} FROM failure_events WHERE failure = ?1
             ORDER BY ts, what, author, result, id"
        );
        self.rows(&sql, vec![s(failure)], failure_event).await
    }

    async fn insert_lesson(&self, l: &Lesson) -> Result<(), Error> {
        crate::check_lesson(l)?;
        let sql = format!(
            "INSERT INTO lessons ({LESSON})
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9
             WHERE EXISTS (SELECT 1 FROM failures WHERE id = ?2)
             ON CONFLICT (id) DO NOTHING"
        );
        if self.run(&sql, lesson_row(l)).await? == 1 {
            return Ok(());
        }
        let stored = self.lesson_by_id(&l.id).await?;
        failures::not_written("lesson", stored, |s| s.differs(l), &l.failure)
    }

    async fn get_lesson(&self, id: &str) -> Result<Option<Lesson>, Error> {
        tokio::task::yield_now().await;
        self.lesson_by_id(id).await
    }

    /// Runs with the searches, since it may go through every lesson to find one.
    async fn list_lessons_for(&self, filter: &LessonFilter) -> Result<Vec<Lesson>, Error> {
        filter.check()?;
        self.retrying(|| {
            let filter = filter.clone();
            self.aside(&self.searches, async move |conn| {
                let sql =
                    format!("SELECT {LESSON} FROM lessons WHERE repo = ?1 AND id > ?2 ORDER BY id");
                let params = vec![s(&filter.repo), s(filter.first())];
                let mut lessons = failures::LessonsFor::new(&filter);
                let mut rows = conn.query(sql, params).await?;
                while !lessons.is_full()
                    && let Some(row) = rows.next().await?
                {
                    lessons.offer(lesson(&row)?);
                }
                Ok(lessons.kept())
            })
        })
        .await
    }

    async fn list_lessons(&self) -> Result<Vec<Lesson>, Error> {
        let sql = format!("SELECT {LESSON} FROM lessons ORDER BY id");
        self.rows(&sql, vec![], lesson).await
    }

    async fn count_lesson_shown(&self, id: &str) -> Result<bool, Error> {
        let sql = count_one("times_shown", "?1");
        Ok(self.run(&sql, vec![s(id)]).await? == 1)
    }

    async fn count_lesson_failed_after(&self, id: &str) -> Result<bool, Error> {
        let sql = count_one("times_failed_after", "?1");
        Ok(self.run(&sql, vec![s(id)]).await? == 1)
    }
}

#[cfg(test)]
mod turns_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::sync::mpsc::{RecvError, RecvTimeoutError, channel};

    /// A read of the board that gives one row and then never ends.
    const ENDLESS: &str = "WITH RECURSIVE n (i, first) AS (
        SELECT COUNT(*), 1 FROM notes UNION ALL SELECT i + 1, 0 FROM n
    ) SELECT i FROM n WHERE first = 1";

    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    async fn stores(test: &str) -> [(Folder, TursoStore); 2] {
        let dir = |mode| {
            let name = format!("crewlog-read-{test}-{mode}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("crew.db").display().to_string();
            (Folder(dir), path)
        };
        let ((plain, path), (mvcc, mvcc_path)) = (dir("plain"), dir("mvcc"));
        let stores = [
            (plain, TursoStore::open(&path).await.unwrap()),
            (mvcc, TursoStore::open_mvcc(&mvcc_path).await.unwrap()),
        ];
        for (_, s) in &stores {
            s.migrate().await.unwrap();
            let note = Note::new("n", 0, "ann", "k", "b");
            s.insert_note(&note, 0).await.unwrap();
        }
        stores
    }

    /// Runs `test` on a runtime with one thread, where nothing is answered while a read
    /// keeps that busy. A test that is held up for ever fails.
    fn within_a_minute(test: impl AsyncFnOnce() + Send + 'static) {
        let (ended, end) = channel::<()>();
        let testing = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(test());
            drop(ended);
        });
        let waited = end.recv_timeout(Duration::from_secs(60));
        assert_eq!(waited, Err(RecvTimeoutError::Disconnected));
        testing.join().unwrap();
    }

    async fn endless(s: &TursoStore, readers: &Arc<Readers>) -> Result<Vec<()>, Error> {
        s.rows_on(readers, ENDLESS, vec![], |_| Ok(())).await
    }

    /// Polls each of `reads` once, which must leave it waiting.
    async fn begin<F: Future>(reads: impl IntoIterator<Item = F>) -> Vec<Pin<Box<F>>> {
        let mut reads: Vec<_> = reads.into_iter().map(Box::pin).collect();
        for read in &mut reads {
            let polled = std::future::poll_fn(|cx| Poll::Ready(read.as_mut().poll(cx)));
            assert!(polled.await.is_pending());
        }
        reads
    }

    #[test]
    fn a_read_that_never_ends_holds_up_no_other_request() {
        within_a_minute(async || {
            for (_folder, s) in stores("endless").await {
                s.insert_task("t", "work", 0).await.unwrap();
                let _search = begin([endless(&s, &s.searches)]).await;
                let _list = begin([endless(&s, &s.lists)]).await;

                assert!(s.get_task("t").await.unwrap().is_some());
                assert!(s.get_note("n").await.unwrap().is_some());
                let note = Note::new("short", 0, "bob", "k", "short");
                s.insert_note_on_task(&note, "t", 0).await.unwrap();
                assert_eq!(s.count_notes().await.unwrap(), 2);
                assert_eq!(s.list_tasks(None).await.unwrap().len(), 1);
                assert_eq!(s.list_notes("t").await.unwrap().len(), 1);
                assert_eq!(s.search_notes("short").await.unwrap().len(), 1);
                assert_eq!(s.snapshot().await.unwrap().tasks.len(), 1);
            }
        });
    }

    /// It goes through every note, so it shares the threads of the searches and no list
    /// waits for it.
    #[test]
    fn the_newest_notes_do_not_keep_a_thread_of_the_lists() {
        within_a_minute(async || {
            for (_folder, s) in stores("newest").await {
                let _lists = begin((0..100).map(|_| endless(&s, &s.lists))).await;
                let got = s.list_recent_notes(&Default::default()).await.unwrap();
                assert_eq!(got.len(), 1);
            }
        });
    }

    /// It reads the whole body of every last note, so it shares the threads of the searches.
    #[test]
    fn the_last_notes_do_not_keep_a_thread_of_the_lists() {
        within_a_minute(async || {
            for (_folder, s) in stores("last").await {
                s.insert_task("t", "work", 0).await.unwrap();
                let note = Note::new("last", 0, "ann", "k", "b");
                s.insert_note_on_task(&note, "t", 0).await.unwrap();
                let _lists = begin((0..100).map(|_| endless(&s, &s.lists))).await;
                assert_eq!(s.list_last_notes().await.unwrap().len(), 1);
            }
        });
    }

    /// Without the index it would read every note for each task, and a sorter would hold
    /// the whole body of every last note.
    #[tokio::test]
    async fn the_last_notes_are_found_in_the_index_and_not_sorted_with_their_bodies() {
        for (_folder, s) in stores("last-plan").await {
            let sql = format!("EXPLAIN QUERY PLAN {LAST_NOTES}");
            let plan = s.rows(&sql, vec![], |row| text(row.get_value(3)?));
            let plan = plan.await.unwrap().join("\n");
            assert!(plan.contains("INDEX notes_last_by_task (task=?)"), "{plan}");
            assert!(!plan.contains("ORDER BY"), "{plan}");
        }
    }

    /// Without the index a pick would read every ended task each time.
    #[tokio::test]
    async fn a_pick_reads_the_unfinished_tasks_by_their_index() {
        for (_folder, s) in stores("pick-plan").await {
            for (repo, selects) in [(None, 2), (Some("web"), 1)] {
                let sql = format!("EXPLAIN QUERY PLAN {}", next_pick_sql(repo));
                let mut params = vec![Value::Text("ann".into()), Value::Integer(0)];
                params.extend(repo.map(|r| Value::Text(r.into())));
                let plan = s.rows(&sql, params, |row| text(row.get_value(3)?));
                let plan = plan.await.unwrap().join("\n");
                let search = "SEARCH tasks USING INDEX tasks_unfinished ";
                assert_eq!(plan.matches(search).count(), selects, "{repo:?}: {plan}");
            }
        }
    }

    /// A pick grows with the board, so it must not read on the thread of its caller.
    #[test]
    fn a_pick_waits_for_a_thread_of_the_lists() {
        within_a_minute(async || {
            for (_folder, s) in stores("pick-kind").await {
                let filter = NextFilter::default();
                let searches = begin((0..100).map(|_| endless(&s, &s.searches))).await;
                assert!(s.pick_next_task("ann", &filter, 0).await.unwrap().is_none());
                drop(searches);

                let _lists = begin((0..100).map(|_| endless(&s, &s.lists))).await;
                let pick = s.pick_next_task("ann", &filter, 0);
                let waited = tokio::time::timeout(Duration::from_millis(500), pick).await;
                assert!(waited.is_err());
            }
        });
    }

    /// The plain lists of failure memory use the threads of the lists. The newest failures
    /// and the lessons of a repo go through every row, so they use those of the searches. One
    /// on the wrong threads never ends here.
    #[test]
    fn failure_memory_lists_run_on_the_right_kind_of_thread() {
        within_a_minute(async || {
            for (_folder, s) in stores("failure-kinds").await {
                s.insert_task("t", "work", 0).await.unwrap();
                let failure = Failure::new("f", "t", 1, "k", "ann", 1, "x");
                s.insert_failure(&failure).await.unwrap();
                let event = FailureEvent::new("e", "f", 1, "solved", "ann", "");
                s.insert_failure_event(&event).await.unwrap();
                let lesson = Lesson::new("l", "f", "web", vec![], "text");
                s.insert_lesson(&lesson).await.unwrap();

                let recent_filter = FailureFilter {
                    limit: Some(1),
                    ..Default::default()
                };
                let mut lesson_filter = LessonFilter::new("web");
                lesson_filter.limit = Some(1);

                let searches = begin((0..100).map(|_| endless(&s, &s.searches))).await;
                assert_eq!(
                    s.list_failures().await.unwrap(),
                    std::slice::from_ref(&failure)
                );
                assert_eq!(
                    s.list_failure_events("f").await.unwrap(),
                    std::slice::from_ref(&event)
                );
                assert_eq!(
                    s.list_lessons().await.unwrap(),
                    std::slice::from_ref(&lesson)
                );
                drop(searches);

                let _lists = begin((0..100).map(|_| endless(&s, &s.lists))).await;
                assert_eq!(
                    s.list_recent_failures(&recent_filter).await.unwrap(),
                    std::slice::from_ref(&failure)
                );
                assert_eq!(
                    s.list_lessons_for(&lesson_filter).await.unwrap(),
                    std::slice::from_ref(&lesson)
                );
            }
        });
    }

    #[test]
    fn searches_and_lists_do_not_wait_for_each_other() {
        within_a_minute(async || {
            for (_folder, s) in stores("kinds").await {
                let searches = begin((0..100).map(|_| endless(&s, &s.searches))).await;
                assert_eq!(s.count_notes().await.unwrap(), 1);
                assert!(s.list_tasks(None).await.unwrap().is_empty());
                assert!(s.list_notes("t").await.unwrap().is_empty());
                drop(searches);

                let _lists = begin((0..100).map(|_| endless(&s, &s.lists))).await;
                assert!(!s.search_notes("b").await.unwrap().is_empty());
                assert!(!s.snapshot().await.unwrap().notes.is_empty());
            }
        });
    }

    /// A read that went on would keep its thread and its transaction for good, and with
    /// them every later read and checkpoint.
    #[test]
    fn a_dropped_read_frees_its_thread_and_its_transaction() {
        within_a_minute(async || {
            for (_folder, s) in stores("drop").await {
                for (later, readers) in [&s.searches, &s.lists].into_iter().enumerate() {
                    let (begun, first) = channel();
                    let reads = begin((0..100).map(|_| {
                        let begun = begun.clone();
                        s.aside(readers, async move |conn| {
                            let mut rows = conn.query(ENDLESS, ()).await?;
                            rows.next().await?;
                            let _ = begun.send(());
                            rows.next().await
                        })
                    }))
                    .await;
                    first.recv().unwrap();
                    let note = Note::new(format!("later{later}"), 0, "ann", "k", "b");
                    s.insert_note(&note, 0).await.unwrap();
                    assert!(s.checkpoint().await.is_err());
                    drop(reads);

                    let next = s.rows_on(readers, "SELECT 1 FROM notes", vec![], |_| Ok(()));
                    assert_eq!(next.await.unwrap().len(), later + 2);
                    while s.checkpoint().await.is_err() {}
                }
            }
        });
    }

    #[test]
    fn a_read_dropped_before_its_turn_never_starts() {
        within_a_minute(async || {
            for (_folder, s) in stores("turn").await {
                let busy = begin((0..100).map(|_| endless(&s, &s.searches))).await;
                let (started, start) = channel();
                let queued = begin([s.aside(&s.searches, async move |_| {
                    let _ = started.send(());
                    Ok(())
                })])
                .await;
                drop(queued);
                drop(busy);

                assert_eq!(start.recv(), Err(RecvError));
            }
        });
    }

    #[test]
    fn a_runtime_can_end_during_a_read() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for (folder, s) in runtime.block_on(stores("runtime")) {
            let s = Arc::new(s);
            let reading = Arc::clone(&s);
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let (started, start) = channel();
            runtime.spawn(async move {
                started.send(()).unwrap();
                reading.rows(ENDLESS, vec![], |_| Ok(())).await
            });
            start.recv().unwrap();
            let (ended, end) = channel();
            std::thread::spawn(move || {
                drop(runtime);
                ended.send(())
            });
            end.recv_timeout(Duration::from_secs(60)).unwrap();
            drop((s, folder));
        }
    }

    /// Turso panics on some damaged files.
    #[tokio::test]
    async fn a_panic_in_a_read_is_an_error_for_its_caller() {
        for (_folder, s) in stores("panic").await {
            let failed = s.rows("SELECT id FROM notes", vec![], |_| panic!("for a test"));
            let failed: Result<Vec<()>, _> = failed.await;
            assert!(matches!(failed, Err(Error::Backend(_))), "{failed:?}");
            assert_eq!(s.count_notes().await.unwrap(), 1);
        }
    }
}
