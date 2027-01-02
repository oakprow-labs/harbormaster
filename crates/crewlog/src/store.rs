use std::cmp::Ordering;
use std::future::Future;

use crate::{Failure, FailureEvent, FailureFilter, Lesson, LessonFilter};

/// An append-only note.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Note {
    pub id: String,
    /// Unix seconds, by the writer's clock.
    pub ts: i64,
    pub author: String,
    /// decision, handoff, observation, ...
    pub kind: String,
    pub body: String,
    /// The task the note belongs to: the one whose claim it was written under, or the one
    /// it was put on with [`Store::insert_note_on_task`]. The store sets it and
    /// `received_at`; what a caller puts in either is not written.
    pub task: Option<String>,
    /// Unix seconds at which the note first arrived, by the clock of whoever runs the
    /// store. `None` for a note from before the column existed (ADR 0062).
    pub received_at: Option<i64>,
}

impl Note {
    pub fn new(
        id: impl Into<String>,
        ts: i64,
        author: impl Into<String>,
        kind: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            ts,
            author: author.into(),
            kind: kind.into(),
            body: body.into(),
            task: None,
            received_at: None,
        }
    }
}

/// Which notes [`Store::list_recent_notes`] gives. The default is the newest 20 of all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct NoteFilter {
    /// Only notes of exactly this author. Case counts.
    pub author: Option<String>,
    /// Only notes of exactly this kind. Case counts.
    pub kind: Option<String>,
    /// How many at most, from 0 to 200. `None` is 20.
    pub limit: Option<i64>,
}

/// A note as [`Store::list_recent_notes`] gives it: with the start of its long texts only.
/// [`Store::get_note`] has the whole of it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NoteSummary {
    pub id: String,
    /// Unix seconds, by the writer's clock.
    pub ts: i64,
    /// The first 200 characters of the author, or all of a shorter one.
    pub author: String,
    /// The first 200 characters of the kind, or all of a shorter one.
    pub kind: String,
    /// As [`Note::task`].
    pub task: Option<String>,
    /// As [`Note::received_at`].
    pub received_at: Option<i64>,
    /// The first 200 characters of the body, or all of a shorter one.
    pub body_start: String,
    /// The length of the whole body in bytes.
    pub body_bytes: u64,
}

/// Which tasks [`Store::claim_next_task`] may choose. The default is all tasks, including
/// those without a repo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct NextFilter {
    /// Only tasks of exactly this repo.
    pub repo: Option<String>,
}

/// The answer of [`Store::claim_next_task`] when a task was claimed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NextTask {
    pub task: Task,
    /// True if an earlier claim on the task had run out and this call took it over.
    pub taken_over: bool,
}

/// A task that one owner can claim.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Task {
    pub id: String,
    pub title: String,
    /// `open`, `claimed`, then `done` or `failed` (ADR 0043), or `cancelled` without being
    /// finished (ADR 0068). An open task with a blocker that is not `done` is `waiting`.
    /// That word is worked out on each read and is not stored, so a [`Snapshot`] has `open`
    /// (ADR 0067).
    pub state: String,
    pub owner: Option<String>,
    /// Starts at 0 and only rises: by one on each claim, takeover, release,
    /// assignment, cancellation and reopen, and by more in a restore (ADR 0063).
    pub version: i64,
    /// Unix seconds at which the claim ends. `None` for a task nobody holds, and for
    /// a claim that `0.1.0-alpha.1` or older stored without a lease, which has no end.
    pub lease_until: Option<i64>,
    pub repo: Option<String>,
    /// Who the task is for: `pc` is for `pc` and every `pc/...`. `None` is anyone.
    pub assignee: Option<String>,
    pub created_by: Option<String>,
    /// Unix seconds at which the task was made. `None` if that was before the column
    /// existed (ADR 0062).
    pub created_at: Option<i64>,
    /// Unix seconds at which the task was last made, claimed, taken over, released,
    /// assigned, finished, cancelled or reopened. A renewal is not a change. `None` if
    /// nothing happened to the task since before the column existed.
    pub updated_at: Option<i64>,
    /// What to do, in full. [`Store::list_tasks`] leaves it out.
    pub brief: Option<String>,
    /// The tasks that must be `done` before this one goes on, in the order of their ids'
    /// bytes. Empty in a [`Snapshot`], which has them as `links`.
    pub blocked_by: Vec<Blocker>,
}

impl Task {
    /// An open task that nobody holds, at version 0, with nothing else set.
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            state: "open".into(),
            owner: None,
            version: 0,
            lease_until: None,
            repo: None,
            assignee: None,
            created_by: None,
            created_at: None,
            updated_at: None,
            brief: None,
            blocked_by: Vec::new(),
        }
    }
}

/// A task that another one waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Blocker {
    pub id: String,
    /// The state that [`Store::get_task`] gives for it, or `missing` if someone deleted its
    /// row by hand. The other task waits until it is `done`.
    pub state: String,
}

/// A task to make with [`Store::create_task`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NewTask {
    pub id: String,
    pub title: String,
    /// Who makes the task.
    pub created_by: String,
    /// What to do, in full.
    pub brief: Option<String>,
    pub repo: Option<String>,
    /// Who the task is for: a machine such as `pc`, or one session such as `pc/alice`.
    /// Only they can claim it or take it over. `None` is anyone.
    pub assignee: Option<String>,
    /// The ids of the tasks that must be `done` before this one goes on, at most 100 (ADR
    /// 0067).
    pub blocked_by: Vec<String>,
}

impl NewTask {
    /// A task with no brief, repo, assignee or blockers.
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        created_by: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            created_by: created_by.into(),
            brief: None,
            repo: None,
            assignee: None,
            blocked_by: Vec::new(),
        }
    }
}

/// The answer of [`Store::create_task`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Created {
    /// False if an earlier call had made the same task.
    pub created: bool,
    /// Whether the name of the task's repo may be misspelled: the repo had no limit and no
    /// unfinished task, and another repo has one of them. [`Store::list_repos`] gives the
    /// names of those. Always false if `created` is false or the task has no repo.
    pub new_repo: bool,
}

/// How many tasks of one repo may be claimed at once.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RepoLimit {
    pub repo: String,
    /// 0 pauses the repo.
    pub max_claims: i64,
}

impl RepoLimit {
    pub fn new(repo: impl Into<String>, max_claims: i64) -> Self {
        Self {
            repo: repo.into(),
            max_claims,
        }
    }
}

/// A repo in the answer of [`Store::list_repos`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Repo {
    pub repo: String,
    /// How many of its tasks may be claimed at once. `None` is no limit.
    pub limit: Option<i64>,
    /// How many of its tasks are claimed, without those whose lease has ended.
    pub claimed: i64,
}

/// A link in a [`Snapshot`]: `task` waits until `blocker` is done.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Link {
    pub task: String,
    pub blocker: String,
}

impl Link {
    pub fn new(task: impl Into<String>, blocker: impl Into<String>) -> Self {
        Self {
            task: task.into(),
            blocker: blocker.into(),
        }
    }
}

/// How a task had ended before it was reopened (ADR 0068).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TaskEnd {
    pub task: String,
    /// The version the task had when it was reopened.
    pub version: i64,
    /// `failed` or `cancelled`.
    pub state: String,
    /// Who failed the task. `None` for a cancelled one.
    pub owner: Option<String>,
    /// The task's `updated_at` before it was reopened: Unix seconds, `None` if it ended
    /// before the column existed (ADR 0062).
    pub ended_at: Option<i64>,
}

impl TaskEnd {
    /// A record with no owner and no time.
    pub fn new(task: impl Into<String>, version: i64, state: impl Into<String>) -> Self {
        Self {
            task: task.into(),
            version,
            state: state.into(),
            owner: None,
            ended_at: None,
        }
    }
}

/// Every task, note, limit, link and record of an ended task of a board, all as they were at
/// one moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Snapshot {
    /// In the order of their ids' bytes, briefs included.
    pub tasks: Vec<Task>,
    /// Oldest first by `ts`, then in the order of their ids' bytes.
    pub notes: Vec<Note>,
    /// In the order of the repos' bytes.
    pub repo_limits: Vec<RepoLimit>,
    /// In the order of the bytes of `task`, then of `blocker`. Either can be the id of a task
    /// that someone deleted by hand.
    pub links: Vec<Link>,
    /// In the order of the bytes of `task`, then of `version`.
    pub task_ends: Vec<TaskEnd>,
    /// In the order of their ids' bytes.
    pub failures: Vec<Failure>,
    /// In the order of the bytes of `failure`, then ts, what, author, result and id.
    pub failure_events: Vec<FailureEvent>,
    /// In the order of their ids' bytes.
    pub lessons: Vec<Lesson>,
}

/// A row of a board. Those of a whole board come in the order of its fields in [`Snapshot`],
/// and those of one kind in the order that is given there.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SnapshotRow {
    Task {
        task: Task,
        /// The ids of its blockers, in the order of their bytes.
        blocked_by: Vec<String>,
    },
    Note(Note),
    RepoLimit(RepoLimit),
    TaskEnd(TaskEnd),
    Failure(Failure),
    FailureEvent(FailureEvent),
    Lesson(Lesson),
}

/// What decides the place of a row in a board.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Place<'a> {
    Task(&'a str),
    Note(i64, &'a str),
    RepoLimit(&'a str),
    TaskEnd(&'a str, i64),
    Failure(&'a str),
    FailureEvent(&'a str, i64, [&'a str; 4]),
    Lesson(&'a str),
}

impl SnapshotRow {
    /// Whether this row comes before `other` in a board, or after it.
    pub fn order(&self, other: &Self) -> Ordering {
        self.place().cmp(&other.place())
    }

    fn place(&self) -> Place<'_> {
        match self {
            Self::Task { task, .. } => Place::Task(&task.id),
            Self::Note(n) => Place::Note(n.ts, &n.id),
            Self::RepoLimit(l) => Place::RepoLimit(&l.repo),
            Self::TaskEnd(e) => Place::TaskEnd(&e.task, e.version),
            Self::Failure(f) => Place::Failure(&f.id),
            Self::FailureEvent(e) => {
                Place::FailureEvent(&e.failure, e.ts, [&e.what, &e.author, &e.result, &e.id])
            }
            Self::Lesson(l) => Place::Lesson(&l.id),
        }
    }

    /// Refuses what a restore refuses in this row, as `check_board` does for a board.
    fn check(&self) -> Result<(), Error> {
        match self {
            Self::Task { task, .. } => crate::check_stored(task),
            Self::RepoLimit(l) => crate::check_limit(l.max_claims),
            Self::Failure(f) => crate::check_failure(f),
            Self::FailureEvent(e) => crate::check_failure_event(e),
            Self::Lesson(l) => crate::check_lesson(l),
            Self::Note(_) | Self::TaskEnd(_) => Ok(()),
        }
    }

    /// The row as a restore at `now` stores it and as it is read back.
    fn restored(mut self, now: i64) -> Self {
        if let Self::Task { task, blocked_by } = &mut self {
            raise_version(task, now);
            blocked_by.sort();
        }
        self
    }
}

/// Where [`Store::restore_rows`] gets the rows of a board. It reads all of them several
/// times. An error is the text of [`Error::Backend`].
pub trait RestoreRows: Send {
    /// The next row, or `None` after the last.
    fn next_row(&mut self) -> Result<Option<SnapshotRow>, String>;
    /// Goes back to the first row.
    fn rewind(&mut self) -> Result<(), String>;
}

/// The rows of a restore as they are stored, from the first on.
pub(crate) struct Restored<'a> {
    rows: &'a mut dyn RestoreRows,
    now: i64,
}

impl<'a> Restored<'a> {
    /// Refuses rows that cannot be restored. Nothing may be made in the database before.
    pub(crate) fn checked(rows: &'a mut dyn RestoreRows, now: i64) -> Result<Self, Error> {
        rows.rewind().map_err(Error::Backend)?;
        let mut last: Option<SnapshotRow> = None;
        while let Some(row) = rows.next_row().map_err(Error::Backend)? {
            row.check()?;
            if last.is_some_and(|last| last.order(&row).is_gt()) {
                let message = "the rows are not in the order of a board";
                return Err(crate::invalid(message.into()));
            }
            last = Some(row);
        }
        Ok(Self { rows, now })
    }

    pub(crate) fn rewind(&mut self) -> Result<(), Error> {
        self.rows.rewind().map_err(Error::Backend)
    }

    pub(crate) fn next(&mut self) -> Result<Option<SnapshotRow>, Error> {
        let Some(row) = self.rows.next_row().map_err(Error::Backend)? else {
            return Ok(None);
        };
        row.check()?;
        Ok(Some(row.restored(self.now)))
    }

    /// Compares the next row, or the end, with what the database gave.
    pub(crate) fn expect(&mut self, stored: Option<&SnapshotRow>) -> Result<(), Error> {
        if self.next()?.as_ref() == stored {
            Ok(())
        } else {
            Err(crate::not_as_written())
        }
    }
}

/// Makes every claim from before a restore at `now` count no longer.
fn raise_version(t: &mut Task, now: i64) {
    // A done task stays done, so no number was given after its last. A failed
    // or cancelled one may have been reopened and claimed since the backup.
    if t.state != "done" {
        t.version = t.version.saturating_add(1).max(now.saturating_mul(1000));
    }
}

impl Snapshot {
    /// The board that a restore at `now` stores, in the order in which it is read back.
    pub(crate) fn restored(&self, now: i64) -> Self {
        let mut board = self.clone();
        for t in &mut board.tasks {
            raise_version(t, now);
        }
        board.tasks.sort_by(|a, b| a.id.cmp(&b.id));
        board
            .notes
            .sort_by(|a, b| (a.ts, &a.id).cmp(&(b.ts, &b.id)));
        board.repo_limits.sort_by(|a, b| a.repo.cmp(&b.repo));
        board
            .links
            .sort_by(|a, b| (&a.task, &a.blocker).cmp(&(&b.task, &b.blocker)));
        board
            .task_ends
            .sort_by(|a, b| (&a.task, a.version).cmp(&(&b.task, b.version)));
        board.failures.sort_by(|a, b| a.id.cmp(&b.id));
        board.failure_events.sort_by(|a, b| {
            (&a.failure, a.ts, &a.what, &a.author, &a.result, &a.id)
                .cmp(&(&b.failure, b.ts, &b.what, &b.author, &b.result, &b.id))
        });
        board.lessons.sort_by(|a, b| a.id.cmp(&b.id));
        board
    }
}

/// Storage errors.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The database stayed busy through every retry. On Postgres a claim, a takeover or a
    /// creation with blockers gives this if it waited 5 seconds for a lock (ADR 0066, 0067);
    /// it has written nothing.
    Busy { attempts: u32 },
    /// The connection URL is not understood.
    Config(String),
    /// Refused. Asking again at once will not help: `message` says what has to change, or
    /// when to come back. `code` is a word for programs, such as `invalid`; a caller must
    /// accept words it does not know.
    Refused { code: String, message: String },
    /// A valid request for something this build does not have yet.
    Unsupported(String),
    /// The store was told to hold its database ([`Db::hold`](crate::Db::hold)) and could
    /// not: another server has it, or it could not be locked again after a lost
    /// connection. [`Store::migrate`] gives it too, when another server has the database
    /// it should upgrade. Nothing was written, and the caller should stop writing.
    NotHeld(String),
    /// Any other backend failure.
    Backend(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Busy { attempts } => write!(f, "database busy after {attempts} attempts"),
            Error::Config(msg) => write!(f, "bad configuration: {msg}"),
            Error::Refused { message, .. } => f.write_str(message),
            Error::Unsupported(msg) => write!(f, "not supported: {msg}"),
            Error::NotHeld(msg) => f.write_str(msg),
            Error::Backend(msg) => write!(f, "storage error: {msg}"),
        }
    }
}

impl std::error::Error for Error {}

/// The operations every backend provides.
///
/// What is written must be storable on every backend: an operation that would store
/// text containing U+0000, or a new note or task id over 1024 bytes, is
/// `Error::Refused` with the code `invalid` and changes nothing.
pub trait Store {
    /// Creates the tables if they are missing, brings an older database up to date and
    /// writes its schema number. A database with a number from a newer version is left
    /// as it is and gives `Error::Unsupported` (ADR 0059).
    ///
    /// On Postgres an upgrade takes the lock of [`Db::hold`](crate::Db::hold) until it is
    /// done, and gives `Error::NotHeld` if another store keeps it for 10 seconds.
    ///
    /// On Turso an upgrade gives `Error::Busy` if another store in the same program keeps
    /// the file busy. No row is lost, and calling `migrate` again completes it (ADR 0062).
    fn migrate(&self) -> impl Future<Output = Result<(), Error>> + Send;
    /// Appends a note that arrived at `now`; a repeated id is ignored, so a retry keeps
    /// the first time.
    fn insert_note(&self, note: &Note, now: i64) -> impl Future<Output = Result<(), Error>> + Send;
    fn get_note(&self, id: &str) -> impl Future<Output = Result<Option<Note>, Error>> + Send;
    fn count_notes(&self) -> impl Future<Output = Result<i64, Error>> + Send;
    /// Notes whose body contains `keyword` as plain text, ignoring case, oldest
    /// first. `%`, `_` and `\` in the keyword are ordinary characters.
    ///
    /// The backends differ outside ASCII: Turso folds the case of ASCII letters
    /// only, Postgres follows the database's locale (ADR 0050).
    fn search_notes(&self, keyword: &str) -> impl Future<Output = Result<Vec<Note>, Error>> + Send;
    /// Notes whose whole body matches the SQL `LIKE` `pattern`, ignoring case
    /// as `search_notes` does, oldest first. `%` matches any run of characters,
    /// `_` one character and `\` escapes either. Use `search_notes` for plain
    /// keywords.
    fn search_notes_pattern(
        &self,
        pattern: &str,
    ) -> impl Future<Output = Result<Vec<Note>, Error>> + Send;
    /// Adds an open, unowned task at version 0, made at `now`. An id that is still in a link
    /// is refused as in `create_task`.
    fn insert_task(
        &self,
        id: &str,
        title: &str,
        now: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// Adds an open, unowned task at version 0, made at `now`.
    ///
    /// Asking again is safe. If the id has a task with the same title, brief, repo and
    /// maker, the answer is `created: false` and nothing changes, whatever happened to
    /// the task since. The assignee and the blockers are not compared. If one of the four
    /// differs, it is `Error::Refused` with the code `already_exists`.
    ///
    /// `Error::Refused` with the code `invalid`: a brief that is empty or over 32,768
    /// bytes, or a `created_by`, `repo` or `assignee` that is empty, over 200 bytes, or
    /// has a space, a control character or an empty part around a `/` (ADR 0071). Also a
    /// `blocked_by` with more than 100 ids, with one of them twice or with the task's own.
    ///
    /// The task and its links are stored together or not at all. If a blocker does not
    /// exist it is `Error::Refused` with the code `no_such_task`. If the id has no task but
    /// is still in a link, because someone deleted its row by hand, the code is `has_links`.
    /// The message names the links, and [`remove_blocker`](Self::remove_blocker) removes
    /// them (ADR 0067). On Postgres a task with blockers can give `Error::Busy`, as a claim
    /// can.
    fn create_task(
        &self,
        task: &NewTask,
        now: i64,
    ) -> impl Future<Output = Result<Created, Error>> + Send;
    /// Makes `id` no longer wait for `blocker`, whatever the state of either; false if it did
    /// not. If that was the last blocker that is not done, the task is `open`. The task itself
    /// does not change: neither its version nor `updated_at` (ADR 0067).
    fn remove_blocker(
        &self,
        id: &str,
        blocker: &str,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    fn get_task(&self, id: &str) -> impl Future<Output = Result<Option<Task>, Error>> + Send;
    /// Claims an open task if its version is still `expected_version`; true means this
    /// call won (ADR 0052). The claim ends at `now + ttl`, so a claimer that crashes does
    /// not keep the task (ADR 0056); [`DEFAULT_LEASE_SECS`](crate::DEFAULT_LEASE_SECS) is
    /// the usual length. A `ttl` over [`MAX_LEASE_SECS`](crate::MAX_LEASE_SECS) is
    /// `Error::Config`, here and in `renew_lease` and `reclaim_expired`.
    ///
    /// If the version and the state are right, one of these can still be in the way, here and
    /// in `reclaim_expired`. The first that is gives an `Error::Refused` with its code:
    ///
    /// - `not_for_you`: a task that has an assignee goes only to that name and to names that
    ///   begin with it and a `/` (ADR 0065).
    /// - `waiting`: a blocker of the task is not `done`. The message names at most five of those
    ///   that are not (ADR 0067).
    /// - `repo_full`: the task's repo has as many claims as its limit. The message says when
    ///   the next lease there ends, if a claim has one and the limit is not 0 (ADR 0066).
    fn claim_task_leased(
        &self,
        id: &str,
        owner: &str,
        expected_version: i64,
        now: i64,
        ttl: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Claims the first ready task for `owner`, or `None` if none is ready now.
    ///
    /// READY means [`claim_task_leased`](Self::claim_task_leased) or
    /// [`reclaim_expired`](Self::reclaim_expired) by `owner` would win at `now`: the task
    /// is `open`, or `claimed` with `lease_until <= now` (a claim without a lease is never
    /// ready); every blocker is `done`; its assignee is absent or `owner` fits it; its repo
    /// has no limit or fewer live claims than that limit (0 is never ready, and a task
    /// without a repo has no limit). A task at version `i64::MAX`, which only a restored
    /// board can have, is never ready: no claim can raise it. With `filter.repo`, only
    /// tasks of exactly that repo; without it, all tasks including those without a repo.
    ///
    /// Tasks whose assignee `owner` fits come first, then tasks for anyone; then the lowest
    /// `updated_at`, with NULL before all; then the lowest id in the order of its bytes. Open
    /// tasks and ended claims share one order. The order may change, and `None` describes
    /// this moment only.
    ///
    /// It picks the first ready task in one read with its brief and blockers, then claims it
    /// with [`claim_task_leased`](Self::claim_task_leased), or takes it over with
    /// [`reclaim_expired`](Self::reclaim_expired) if its claim had ended, at the version it
    /// read. If another store wins first, it picks again, at most 16 picks in all, then gives
    /// [`Error::Busy`] with `attempts: 16`. Every other error goes to the caller.
    ///
    /// `owner`, `ttl` and `filter.repo` are checked as in `claim_task_leased` and
    /// `create_task`, before the first read: a bad one is an error even when nothing is ready.
    fn claim_next_task(
        &self,
        owner: &str,
        filter: &NextFilter,
        now: i64,
        ttl: i64,
    ) -> impl Future<Output = Result<Option<NextTask>, Error>> + Send;
    /// Extends `owner`'s live lease to `now + ttl`; false if it is not theirs, has
    /// expired, or `version` is not the claim's version, which stays the same.
    fn renew_lease(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
        ttl: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Gives a task whose lease has expired (`now >= lease_until`) to `owner`, with a
    /// new lease, if `version` is the expired claim's version. The version rises by one.
    ///
    /// The claim that ran out is recorded as a [`Failure`] of the kind `lapsed`, with it or
    /// not at all (ADR 9013). [`assign_task`](Self::assign_task) and
    /// [`cancel_task`](Self::cancel_task) do the same for such a claim.
    fn reclaim_expired(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
        ttl: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Tasks in id order, without their briefs; with `state`, only those in that state. A
    /// task that waits for another one is in `waiting` and not in `open`.
    fn list_tasks(
        &self,
        state: Option<&str>,
    ) -> impl Future<Output = Result<Vec<Task>, Error>> + Send;
    /// Every row of the board with every column, read in one transaction (ADR 0063).
    /// All of it is held in memory, and the transaction is over when this returns.
    fn snapshot(&self) -> impl Future<Output = Result<Snapshot, Error>> + Send;
    /// Reads the board as [`snapshot`](Self::snapshot) does, but gives it to `take` row by
    /// row, so that only a few rows are in memory. A link of a task that has no row is left
    /// out. The transaction is open until `take` has had the last row, and it holds up
    /// checkpoints and a connection or a thread of the store. So `take` must not wait for
    /// something slow, such as a network; it runs where it may block for a moment.
    ///
    /// An error of `take` ends the read and comes back. After any error, `take` may have had
    /// some of the rows.
    fn snapshot_rows(
        &self,
        take: impl FnMut(SnapshotRow) -> Result<(), Error> + Send + 'static,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// Puts `board` in an empty database, all of it or nothing, and makes the tables if
    /// they are missing. A database that has a task, a note, a limit, a link or a record of
    /// an ended task is left as it is and gives `Error::Refused` with the code `not_empty`
    /// (ADR 0063). These in `board` are refused with the code `invalid`, before anything is
    /// made: a limit below 0, and a task that is `waiting` or has a `blocked_by`.
    ///
    /// Every field is stored as `board` has it, except the version of a task that is not
    /// `done`. That becomes `now` (Unix seconds) times 1000, or one more than it was if
    /// that is higher, so no claim from before the restore still counts. If the same board
    /// is restored a second time, that needs a `now` that is later than the last one and
    /// past the versions in `board`.
    ///
    /// On Postgres this takes the lock that `migrate` takes, with the same errors.
    fn restore(&self, board: &Snapshot, now: i64)
    -> impl Future<Output = Result<(), Error>> + Send;
    /// [`restore`](Self::restore) of rows that are read one at a time, in the order of a
    /// [`SnapshotRow`]. Rows that could not be restored or are in another order are refused
    /// before anything is made.
    ///
    /// `rows` is read at least three times. The first reading is only checked, and nothing of
    /// it is kept to compare with. The rows of a later reading are written, and what the
    /// database then gives back is compared with the reading after that one, as the rows are
    /// stored: with the new versions, and the blockers of each task in order. If the two
    /// differ, if `rows` gives an error, or if it gives a row that could not be restored,
    /// nothing is kept. So rows that change after the first reading and then stay the same
    /// are stored.
    fn restore_rows(
        &self,
        rows: &mut dyn RestoreRows,
        now: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// Ends `owner`'s claim as `outcome` (`done` or `failed`) if `version` is the
    /// claim's version and its lease is live or absent. Any other outcome is
    /// `Error::Config`. A finished task cannot be claimed. A `done` one is final, and a
    /// `failed` one can be reopened with [`reopen_task`](Self::reopen_task).
    ///
    /// A claim that ends as `failed` is recorded as a [`Failure`] of that kind, with it or
    /// not at all (ADR 9013). On Postgres that can give `Error::Busy`, as a claim can.
    fn finish_task(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
        outcome: &str,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Gives `owner`'s claim back under the same rules as `finish_task`: the task
    /// is `open` and unowned again, and its version rises so the old holder is fenced.
    fn release_task(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Makes the task one for `assignee`, or for anyone with `None`. It works on an open
    /// task, and on a claim whose lease has ended (`now >= lease_until`), which it also
    /// gives back: the task is `open` and unowned. The version rises by one each time, so
    /// a claim at the version from before is refused (ADR 0065).
    ///
    /// `expected_version` is the version the caller read. False means that nothing
    /// changed: the version is another one, the claim is live or has no lease, or the task
    /// is finished, cancelled or does not exist. Anyone may assign a task.
    ///
    /// An `assignee` that `create_task` would refuse is `Error::Refused` with the code
    /// `invalid`. On Postgres this can give `Error::Busy`, as a claim can.
    fn assign_task(
        &self,
        id: &str,
        assignee: Option<&str>,
        expected_version: i64,
        now: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Ends a task that nobody will work on: its state is `cancelled`, it has no owner and no
    /// lease, and its version rises by one. It works on an open task, also a waiting one, one
    /// that is for someone or one in a paused repo, and on a claim whose lease has ended
    /// (`now >= lease_until`). Its links and notes stay, and a task that waits for it goes on
    /// waiting, because only `done` counts as finished (ADR 0068).
    ///
    /// `expected_version` is the version the caller read. False means that nothing changed:
    /// the version is another one, the claim is live or has no lease, or the task is done,
    /// failed, cancelled or does not exist. Anyone may cancel a task, and
    /// [`reopen_task`](Self::reopen_task) takes a cancellation back. On Postgres this can
    /// give `Error::Busy`, as a claim can.
    fn cancel_task(
        &self,
        id: &str,
        expected_version: i64,
        now: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Makes a `failed` or `cancelled` task open again, with no owner, and raises its version
    /// by one. Its title, brief, repo, assignee, links and notes stay. How it had ended is
    /// kept as a [`TaskEnd`], written together with the change or not at all (ADR 0068).
    ///
    /// `expected_version` is the version the caller read. False means that nothing changed:
    /// the version is another one, or the task is open, claimed, done or does not exist.
    /// Anyone may reopen a task. On Postgres this can give `Error::Busy`, as a claim can.
    fn reopen_task(
        &self,
        id: &str,
        expected_version: i64,
        now: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Sets how many tasks of `repo` may be claimed at once. 0 pauses the repo, and `None`
    /// takes the limit away. A claim whose lease has ended does not count. The limit is a
    /// part of each claim and takeover, so claims at the same moment cannot pass it. It
    /// ends no claim, and a renewal, a finish and a release do not look at it (ADR 0066).
    ///
    /// `Error::Refused` with the code `invalid`: a limit below 0, or a `repo` that
    /// `create_task` would refuse.
    fn set_repo_limit(
        &self,
        repo: &str,
        limit: Option<i64>,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// Every repo that has a limit or a task that is not `done`, `failed` or `cancelled`,
    /// in the order of the repos' bytes. `now` says which leases have ended.
    fn list_repos(&self, now: i64) -> impl Future<Output = Result<Vec<Repo>, Error>> + Send;
    /// Appends `note` only while `owner` holds a live claim on `task_id` at `version`
    /// (the rules of `finish_task`); false means nothing was written. Repeating an
    /// id that was already written is accepted and changes nothing. The note keeps
    /// `task_id`, and `now` as the time it arrived.
    fn insert_note_fenced(
        &self,
        note: &Note,
        task_id: &str,
        owner: &str,
        version: i64,
        now: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Appends a note that belongs to `task_id`, whatever the task's state and whoever
    /// holds it. The note keeps `task_id`, and `now` as the time it arrived.
    ///
    /// If there is no such task it is `Error::Refused` with the code `no_such_task`, and
    /// nothing is written. An id that is there already is accepted and changes nothing,
    /// as in `insert_note`: the first note stays as it was, also if it belongs to another
    /// task or to none.
    fn insert_note_on_task(
        &self,
        note: &Note,
        task_id: &str,
        now: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// The notes that belong to `task_id`, oldest first by their `ts`, then by id. A task
    /// without notes and one that does not exist give none.
    fn list_notes(&self, task_id: &str) -> impl Future<Output = Result<Vec<Note>, Error>> + Send;
    /// The newest notes first, by `ts`, the writers' clocks, then by id in the order of its
    /// bytes. A note with a `ts` far ahead stays in front, and one with a `ts` far behind
    /// drops out. There is no way past the limit. A limit under 0 or over 200, or U+0000
    /// in a filter, is `Error::Refused` with the code `invalid`.
    fn list_recent_notes(
        &self,
        filter: &NoteFilter,
    ) -> impl Future<Output = Result<Vec<NoteSummary>, Error>> + Send;
    /// The last note of each task that has one, newest first by `ts`, then by id in the
    /// order of its bytes. A note without a task is not included. Each has the start of
    /// its long texts only, as [`Store::list_recent_notes`] gives them. There is no limit, as
    /// there is none for [`Store::list_tasks`].
    fn list_last_notes(&self) -> impl Future<Output = Result<Vec<NoteSummary>, Error>> + Send;
    /// Records a failure. Sending the same one again changes nothing.
    ///
    /// `Error::Refused` with the code `already_exists`: another failure has the id.
    /// `no_such_task`: there is no task `task`. `no_such_failure`: the `parent` is not
    /// there. `invalid`: see [`crate::check_failure`],
    /// or the failure is its own `parent`.
    fn insert_failure(&self, failure: &Failure) -> impl Future<Output = Result<(), Error>> + Send;
    fn get_failure(&self, id: &str) -> impl Future<Output = Result<Option<Failure>, Error>> + Send;
    /// The newest failures first, by `ts`, then by id in the order of its bytes. A limit
    /// under 0 or over 200, or U+0000 in a filter, is `Error::Refused` with the code
    /// `invalid`.
    fn list_recent_failures(
        &self,
        filter: &FailureFilter,
    ) -> impl Future<Output = Result<Vec<Failure>, Error>> + Send;
    /// Every failure, in the order of their ids' bytes. It holds them all in memory.
    fn list_failures(&self) -> impl Future<Output = Result<Vec<Failure>, Error>> + Send;
    /// Appends an event to a failure. Sending the same one again changes nothing.
    ///
    /// `Error::Refused` with the code `already_exists`, `no_such_failure` or `invalid` (see
    /// [`crate::check_failure_event`]).
    fn insert_failure_event(
        &self,
        event: &FailureEvent,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    fn get_failure_event(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<Option<FailureEvent>, Error>> + Send;
    /// The events of `failure`, oldest first by `ts`, then what, author,
    /// result and id.
    fn list_failure_events(
        &self,
        failure: &str,
    ) -> impl Future<Output = Result<Vec<FailureEvent>, Error>> + Send;
    /// Records a lesson. Sending the same one again changes nothing, also after its state
    /// or counts have moved.
    ///
    /// `Error::Refused` with the code `already_exists`, `no_such_failure` or `invalid` (see
    /// [`crate::check_lesson`]).
    fn insert_lesson(&self, lesson: &Lesson) -> impl Future<Output = Result<(), Error>> + Send;
    fn get_lesson(&self, id: &str) -> impl Future<Output = Result<Option<Lesson>, Error>> + Send;
    /// The lessons of one repo, in the order of their ids' bytes. A limit under 0 or over
    /// 200, or U+0000 in `repo` or `after`, is `Error::Refused` with the code `invalid`.
    fn list_lessons_for(
        &self,
        filter: &LessonFilter,
    ) -> impl Future<Output = Result<Vec<Lesson>, Error>> + Send;
    /// Every lesson, in the order of their ids' bytes. It holds them all in memory.
    fn list_lessons(&self) -> impl Future<Output = Result<Vec<Lesson>, Error>> + Send;
    /// Adds one to `times_shown`, up to `i64::MAX`. False if there is no such lesson.
    /// Sending it again counts again.
    fn count_lesson_shown(&self, id: &str) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Adds one to `times_failed_after`, in the same way.
    fn count_lesson_failed_after(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
}
