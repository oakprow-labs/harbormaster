//! Failure memory: failures, what happened to them later, and the lessons learned from
//! them (ADR 0158). Failures and events are only added. A lesson's two counts rise; nothing
//! else of it changes.

use crate::{Error, check_not_negative, invalid};

/// The longest id of a failure, an event or a lesson, the longest name of a task in one of
/// them, and the longest path, in bytes.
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
            state: LESSON_STATES[0].into(),
            times_shown: 0,
            times_failed_after: 0,
        }
    }

    /// Whether `other` is this lesson sent again. The state and the counts may have moved.
    pub(crate) fn same_record(&self, other: &Self) -> bool {
        (&self.failure, &self.repo, &self.paths, &self.text)
            == (&other.failure, &other.repo, &other.paths, &other.text)
    }
}

/// Free text, which is shown to agents and in terminals: 1 to `max` bytes, and no control
/// character or line end but line feed and tab.
fn check_free(field: &str, value: &str, max: usize) -> Result<(), Error> {
    crate::check_text(field, value)?;
    if value.is_empty() {
        return Err(invalid(format!("`{field}` must not be empty")));
    }
    if value.len() > max {
        return Err(invalid(format!(
            "`{field}` must be at most {max} bytes, not {}",
            value.len()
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
        "`{field}` must be one of {}, not {value:?}",
        listed.join(", ")
    )))
}

/// Refuses a failure that the databases must not hold.
pub fn check_failure(failure: &Failure) -> Result<(), Error> {
    check_free("id", &failure.id, MAX_ID_BYTES)?;
    check_free("task", &failure.task, MAX_ID_BYTES)?;
    check_word("kind", &failure.kind)?;
    check_word("author", &failure.author)?;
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
    check_free("id", &event.id, MAX_ID_BYTES)?;
    check_free("failure", &event.failure, MAX_ID_BYTES)?;
    check_listed("what", &event.what, &FAILURE_EVENTS)?;
    check_word("author", &event.author)?;
    if !event.result.is_empty() {
        check_free("result", &event.result, MAX_EVENT_RESULT_BYTES)?;
    }
    Ok(())
}

/// Refuses a lesson that the databases must not hold.
pub fn check_lesson(lesson: &Lesson) -> Result<(), Error> {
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
    check_listed("state", &lesson.state, &LESSON_STATES)?;
    check_not_negative("times_shown", lesson.times_shown)?;
    check_not_negative("times_failed_after", lesson.times_failed_after)
}

/// The answer to an insert that wrote nothing. `stored` has the id of the record, and
/// `same` says whether it is the same record; without one, the failure `needs` is missing.
pub(crate) fn not_written<T>(
    what: &str,
    stored: Option<T>,
    same: impl FnOnce(&T) -> bool,
    needs: &str,
) -> Result<(), Error> {
    let refused = |code: &str, message| {
        Err(Error::Refused {
            code: code.into(),
            message,
        })
    };
    match stored {
        Some(stored) if same(&stored) => Ok(()),
        Some(_) => refused(
            "already_exists",
            format!("another {what} with this `id` exists"),
        ),
        None => refused(
            "no_such_failure",
            format!("there is no failure {}", crate::shown(needs)),
        ),
    }
}
