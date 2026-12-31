//! Failure memory: failures, what happened to them later, and the lessons learned from
//! them (ADR 0164). Failures and events are only added. A lesson's two counts rise; nothing
//! else of it changes.

use std::collections::HashSet;

use crate::{Error, check_not_negative, invalid};

/// The longest id of a failure, an event or a lesson, the longest name of a task in one of
/// them, and the longest path or name of a test, in bytes.
const MAX_ID_BYTES: usize = crate::MAX_ID_BYTES;
/// The longest kind, author, repo, commit, fingerprint or file hash, in bytes.
const MAX_WORD_BYTES: usize = crate::MAX_NAME_BYTES;
/// The longest summary of a failure, in bytes.
pub const MAX_FAILURE_SUMMARY_BYTES: usize = 1024;
/// The most files a failure may name.
pub const MAX_FAILURE_FILES: usize = 32;
/// The longest result of an event, in bytes.
pub const MAX_EVENT_RESULT_BYTES: usize = 1024;
/// The longest text of a lesson, in bytes.
pub const MAX_LESSON_TEXT_BYTES: usize = 1000;
/// The most lines a lesson's text may have.
pub const MAX_LESSON_LINES: usize = 5;
/// The most paths a lesson may name.
pub const MAX_LESSON_PATHS: usize = 32;
/// How the id of each record starts that the store makes itself (ADR 0190).
pub const OWN_FAILURE_PREFIX: &str = "task-failure-";
/// What can happen to a failure after it is recorded.
pub const FAILURE_EVENTS: [&str; 5] = ["replayed", "rerun", "solved", "proof", "parked"];
/// What a lesson can be. The first is what a new one is.
pub const LESSON_STATES: [&str; 3] = ["new", "active", "parked"];

/// A file touched by a failure: its name, content hash and size. The file itself stays
/// outside the database.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FailureFile {
    pub name: String,
    pub hash: String,
    pub size: i64,
}

impl FailureFile {
    pub fn new(name: impl Into<String>, hash: impl Into<String>, size: i64) -> Self {
        Self {
            name: name.into(),
            hash: hash.into(),
            size,
        }
    }
}

/// One recorded failure. A failure is never changed or deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Failure {
    pub id: String,
    pub task: String,
    pub claim_version: i64,
    pub kind: String,
    pub author: String,
    /// Unix seconds, by the writer's clock.
    pub ts: i64,
    /// Empty if not known.
    pub start_commit: String,
    /// Empty if there is none.
    pub fingerprint: String,
    /// What broke.
    pub summary: String,
    pub files: Vec<FailureFile>,
    /// The failure this one follows from, if any.
    pub parent: Option<String>,
}

impl Failure {
    pub fn new(
        id: impl Into<String>,
        task: impl Into<String>,
        claim_version: i64,
        kind: impl Into<String>,
        author: impl Into<String>,
        ts: i64,
        summary: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            task: task.into(),
            claim_version,
            kind: kind.into(),
            author: author.into(),
            ts,
            start_commit: String::new(),
            fingerprint: String::new(),
            summary: summary.into(),
            files: Vec::new(),
            parent: None,
        }
    }
}

/// Which failures [`crate::Store::list_recent_failures`] gives. The default is the newest 20
/// of all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FailureFilter {
    /// Only failures of the task with this id.
    pub task: Option<String>,
    /// How many at most, from 0 to 200. `None` is 20.
    pub limit: Option<i64>,
}

/// Something that happened to a failure after it was recorded. Events are only added.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FailureEvent {
    /// Chosen by the writer, so that sending the event again stores it once.
    pub id: String,
    pub failure: String,
    /// Unix seconds, by the writer's clock.
    pub ts: i64,
    /// One of [`FAILURE_EVENTS`].
    pub what: String,
    pub author: String,
    pub result: String,
}

impl FailureEvent {
    pub fn new(
        id: impl Into<String>,
        failure: impl Into<String>,
        ts: i64,
        what: impl Into<String>,
        author: impl Into<String>,
        result: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            failure: failure.into(),
            ts,
            what: what.into(),
            author: author.into(),
            result: result.into(),
        }
    }
}

/// A lesson learned from a failure, and how it has done since.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Lesson {
    pub id: String,
    pub failure: String,
    pub repo: String,
    pub paths: Vec<String>,
    pub text: String,
    /// The test that the lesson promises, by name, if it names one.
    pub test: Option<String>,
    /// One of [`LESSON_STATES`].
    pub state: String,
    pub times_shown: i64,
    pub times_failed_after: i64,
}

impl Lesson {
    pub fn new(
        id: impl Into<String>,
        failure: impl Into<String>,
        repo: impl Into<String>,
        paths: Vec<String>,
        text: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            failure: failure.into(),
            repo: repo.into(),
            paths,
            text: text.into(),
            test: None,
            state: LESSON_STATES[0].into(),
            times_shown: 0,
            times_failed_after: 0,
        }
    }

    /// The first field in which `other`, with the same id, is another lesson. The state
    /// and the counts may have moved.
    pub(crate) fn differs(&self, other: &Self) -> Option<&'static str> {
        let Self {
            id: _,
            failure,
            repo,
            paths,
            text,
            test,
            state: _,
            times_shown: _,
            times_failed_after: _,
        } = self;
        first_differing([
            ("failure", *failure == other.failure),
            ("repo", *repo == other.repo),
            ("paths", *paths == other.paths),
            ("text", *text == other.text),
            ("test", *test == other.test),
        ])
    }
}

impl Failure {
    /// The first field in which `other`, with the same id, is another failure.
    pub(crate) fn differs(&self, other: &Self) -> Option<&'static str> {
        let Self {
            id: _,
            task,
            claim_version,
            kind,
            author,
            ts,
            start_commit,
            fingerprint,
            summary,
            files,
            parent,
        } = self;
        first_differing([
            ("task", *task == other.task),
            ("claim_version", *claim_version == other.claim_version),
            ("kind", *kind == other.kind),
            ("author", *author == other.author),
            ("ts", *ts == other.ts),
            ("start_commit", *start_commit == other.start_commit),
            ("fingerprint", *fingerprint == other.fingerprint),
            ("summary", *summary == other.summary),
            ("files", *files == other.files),
            ("parent", *parent == other.parent),
        ])
    }
}

impl FailureEvent {
    /// The first field in which `other`, with the same id, is another event.
    pub(crate) fn differs(&self, other: &Self) -> Option<&'static str> {
        let Self {
            id: _,
            failure,
            ts,
            what,
            author,
            result,
        } = self;
        first_differing([
            ("failure", *failure == other.failure),
            ("ts", *ts == other.ts),
            ("what", *what == other.what),
            ("author", *author == other.author),
            ("result", *result == other.result),
        ])
    }
}

/// Which lessons [`crate::Store::list_lessons_for`] gives.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LessonFilter {
    pub repo: String,
    /// Only lessons that name one of these paths, in the same words, and those that name
    /// none, which are for the whole repo. Empty for every lesson of the repo.
    pub paths: Vec<String>,
    /// Only lessons whose id comes after this one, in the order of their bytes: the last id
    /// of a full list gives the next one.
    pub after: Option<String>,
    /// How many at most, from 0 to 200. `None` is 20.
    pub limit: Option<i64>,
}

impl LessonFilter {
    pub fn new(repo: impl Into<String>) -> Self {
        Self {
            repo: repo.into(),
            paths: Vec::new(),
            after: None,
            limit: None,
        }
    }

    pub(crate) fn check(&self) -> Result<(), Error> {
        crate::check_text("repo", &self.repo)?;
        crate::check_text("after", self.first())?;
        crate::list_limit(self.limit).map(drop)
    }

    /// What the ids come after. No id is empty.
    pub(crate) fn first(&self) -> &str {
        self.after.as_deref().unwrap_or_default()
    }
}

/// Keeps those rows of a repo that a [`LessonFilter`] asks for, and never more, so that a
/// read of many lessons holds only its answer.
pub(crate) struct LessonsFor<'a> {
    paths: HashSet<&'a str>,
    limit: usize,
    kept: Vec<Lesson>,
}

impl<'a> LessonsFor<'a> {
    /// `filter` has been checked.
    pub(crate) fn new(filter: &'a LessonFilter) -> Self {
        let limit = crate::list_limit(filter.limit).unwrap_or_default();
        Self {
            paths: filter.paths.iter().map(String::as_str).collect(),
            limit: usize::try_from(limit).unwrap_or_default(),
            kept: Vec::new(),
        }
    }

    pub(crate) fn is_full(&self) -> bool {
        self.kept.len() >= self.limit
    }

    pub(crate) fn offer(&mut self, lesson: Lesson) {
        let everywhere = self.paths.is_empty() || lesson.paths.is_empty();
        if everywhere || lesson.paths.iter().any(|p| self.paths.contains(&**p)) {
            self.kept.push(lesson);
        }
    }

    pub(crate) fn kept(self) -> Vec<Lesson> {
        self.kept
    }
}

fn first_differing<const N: usize>(fields: [(&'static str, bool); N]) -> Option<&'static str> {
    let differing = fields.into_iter().find(|(_, same)| !same);
    differing.map(|(field, _)| field)
}

/// A claim owner or a task id, which may be any text the databases hold.
fn check_as_claimed(field: &str, value: &str, max: usize) -> Result<(), Error> {
    crate::check_text(field, value)?;
    if value.len() > max {
        return Err(invalid(format!(
            "`{field}` must be at most {max} bytes, not {}",
            value.len()
        )));
    }
    Ok(())
}

/// Free text, which is shown to agents and in terminals: 1 to `max` bytes, not only white
/// space, and no control character or line end but line feed and tab.
fn check_free(field: &str, value: &str, max: usize) -> Result<(), Error> {
    check_as_claimed(field, value, max)?;
    if value.trim().is_empty() {
        return Err(invalid(format!(
            "`{field}` must not be empty or only white space"
        )));
    }
    let refused = |c: char| c.is_control() && !matches!(c, '\n' | '\t');
    if value.contains(|c| refused(c) || matches!(c, '\u{2028}' | '\u{2029}')) {
        return Err(invalid(format!(
            "`{field}` must not contain control characters or line ends other than \
             line feed and tab"
        )));
    }
    Ok(())
}

/// A name such as `web` or `pc/alice`.
fn check_word(field: &str, value: &str) -> Result<(), Error> {
    crate::check_text(field, value)?;
    crate::check_name(field, value)
}

fn check_count(field: &str, count: usize, max: usize) -> Result<(), Error> {
    if count > max {
        return Err(invalid(format!("at most {max} {field}, not {count}")));
    }
    Ok(())
}

fn check_listed(field: &str, value: &str, listed: &[&str]) -> Result<(), Error> {
    if listed.contains(&value) {
        return Ok(());
    }
    Err(invalid(format!(
        "`{field}` must be one of {}, not {}",
        listed.join(", "),
        crate::shown(value)
    )))
}

/// Says which record was refused, as a restore and a backup file have many.
fn named(what: &str, id: &str, checked: Result<(), Error>) -> Result<(), Error> {
    checked.map_err(|e| match e {
        Error::Refused { code, message } => Error::Refused {
            code,
            message: format!("{what} {}: {message}", crate::shown(id)),
        },
        other => other,
    })
}

/// Refuses a failure that the databases must not hold.
pub fn check_failure(failure: &Failure) -> Result<(), Error> {
    named("failure", &failure.id, check_failure_fields(failure))
}

fn check_failure_fields(failure: &Failure) -> Result<(), Error> {
    check_free("id", &failure.id, MAX_ID_BYTES)?;
    check_as_claimed("task", &failure.task, MAX_ID_BYTES)?;
    check_word("kind", &failure.kind)?;
    check_as_claimed("author", &failure.author, MAX_WORD_BYTES)?;
    check_not_negative("claim_version", failure.claim_version)?;
    for (field, value) in [
        ("start_commit", &failure.start_commit),
        ("fingerprint", &failure.fingerprint),
    ] {
        if !value.is_empty() {
            check_word(field, value)?;
        }
    }
    check_free("summary", &failure.summary, MAX_FAILURE_SUMMARY_BYTES)?;
    check_count("files", failure.files.len(), MAX_FAILURE_FILES)?;
    for file in &failure.files {
        check_free("file name", &file.name, MAX_ID_BYTES)?;
        check_free("file hash", &file.hash, MAX_WORD_BYTES)?;
        check_not_negative("size", file.size)?;
    }
    if let Some(parent) = &failure.parent {
        check_free("parent", parent, MAX_ID_BYTES)?;
    }
    Ok(())
}

/// The record of a claim that its owner finished as `failed` (ADR 0190).
pub(crate) fn failed(task: &str, version: i64, owner: &str, now: i64) -> Option<Failure> {
    task_failure(task, version, "failed", owner, now, "task failed")
}

/// The record of a claim that ran out and was taken from its owner (ADR 0190).
pub(crate) fn lapsed(task: &str, version: i64, owner: &str, now: i64) -> Option<Failure> {
    task_failure(task, version, "lapsed", owner, now, "claim lapsed")
}

/// A claim takes an owner of any length, so the author is its first [`MAX_WORD_BYTES`].
/// `None` for a task that no record can name: an old one whose id is too long. Either way
/// the task must go on, or nobody could ever end or free it.
fn task_failure(
    task: &str,
    version: i64,
    kind: &str,
    owner: &str,
    now: i64,
    summary: &str,
) -> Option<Failure> {
    let author = &owner[..owner.floor_char_boundary(MAX_WORD_BYTES)];
    let id = task_failure_id(task, version, kind);
    let failure = Failure::new(id, task, version, kind, author, now, summary);
    check_failure(&failure).is_ok().then_some(failure)
}

/// A hash, since a task id may be too long for a part of an id or have characters that an
/// id may not.
fn task_failure_id(task: &str, claim_version: i64, kind: &str) -> String {
    const OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET;
    let mut feed = |bytes: &[u8]| {
        for &byte in bytes {
            hash ^= u128::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
    };
    feed(&(task.len() as u64).to_be_bytes());
    feed(task.as_bytes());
    feed(&claim_version.to_be_bytes());
    feed(&(kind.len() as u64).to_be_bytes());
    feed(kind.as_bytes());
    format!("{OWN_FAILURE_PREFIX}{hash:032x}")
}

/// What an insert refuses beyond [`check_failure`]. A restore takes a board as it is.
pub(crate) fn check_new_failure(failure: &Failure) -> Result<(), Error> {
    check_failure(failure)?;
    if failure.parent.as_ref() == Some(&failure.id) {
        return Err(invalid("a failure cannot be its own `parent`".into()));
    }
    Ok(())
}

/// Refuses an event that the databases must not hold.
pub fn check_failure_event(event: &FailureEvent) -> Result<(), Error> {
    named("failure event", &event.id, check_event_fields(event))
}

fn check_event_fields(event: &FailureEvent) -> Result<(), Error> {
    check_free("id", &event.id, MAX_ID_BYTES)?;
    check_free("failure", &event.failure, MAX_ID_BYTES)?;
    check_listed("what", &event.what, &FAILURE_EVENTS)?;
    check_as_claimed("author", &event.author, MAX_WORD_BYTES)?;
    if !event.result.is_empty() {
        check_free("result", &event.result, MAX_EVENT_RESULT_BYTES)?;
    }
    Ok(())
}

/// Refuses a lesson that the databases must not hold.
pub fn check_lesson(lesson: &Lesson) -> Result<(), Error> {
    named("lesson", &lesson.id, check_lesson_fields(lesson))
}

fn check_lesson_fields(lesson: &Lesson) -> Result<(), Error> {
    check_free("id", &lesson.id, MAX_ID_BYTES)?;
    check_free("failure", &lesson.failure, MAX_ID_BYTES)?;
    check_word("repo", &lesson.repo)?;
    check_count("paths", lesson.paths.len(), MAX_LESSON_PATHS)?;
    for path in &lesson.paths {
        check_free("path", path, MAX_ID_BYTES)?;
    }
    check_free("text", &lesson.text, MAX_LESSON_TEXT_BYTES)?;
    let lines = lesson.text.lines().count();
    if lines > MAX_LESSON_LINES {
        return Err(invalid(format!(
            "`text` must have at most {MAX_LESSON_LINES} lines, not {lines}"
        )));
    }
    if let Some(test) = &lesson.test {
        check_free("test", test, MAX_ID_BYTES)?;
    }
    check_listed("state", &lesson.state, &LESSON_STATES)?;
    check_not_negative("times_shown", lesson.times_shown)?;
    check_not_negative("times_failed_after", lesson.times_failed_after)
}

/// The answer to an insert that wrote nothing. `stored` has the id of the record, and
/// `differs` names a field if it is another record; without one, the failure `needs` is
/// missing.
pub(crate) fn not_written<T>(
    what: &str,
    stored: Option<T>,
    differs: impl FnOnce(&T) -> Option<&'static str>,
    needs: &str,
) -> Result<(), Error> {
    let refused = |code: &str, message| {
        Err(Error::Refused {
            code: code.into(),
            message,
        })
    };
    match stored.as_ref().map(differs) {
        Some(None) => Ok(()),
        Some(Some(field)) => refused(
            "already_exists",
            format!("another {what} with this `id` exists and has a different `{field}`"),
        ),
        None => refused(
            "no_such_failure",
            format!("there is no failure {}", crate::shown(needs)),
        ),
    }
}
