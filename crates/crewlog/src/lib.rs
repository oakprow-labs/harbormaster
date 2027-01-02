//! Storage layer for harbormaster.

/// Rewrites `?` markers into numbered `$n` markers, skipping string
/// literals and quoted identifiers.
pub fn numbered_placeholders(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 8);
    let mut quote: Option<char> = None;
    let mut count = 0usize;
    for c in sql.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => {
                quote = None;
                out.push(c);
            }
            (None, '\'' | '"') => {
                quote = Some(c);
                out.push(c);
            }
            (None, '?') => {
                count += 1;
                out.push('$');
                out.push_str(&count.to_string());
            }
            _ => out.push(c),
        }
    }
    out
}

mod db;
mod failures;
mod json;
mod links;
mod new_mvcc;
mod pg_store;
mod private;
mod readers;
mod schema;
mod store;
mod turso_store;

pub use db::{Db, connect};
pub use failures::{
    FAILURE_EVENTS, Failure, FailureEvent, FailureFile, FailureFilter, LESSON_STATES, Lesson,
    LessonFilter, MAX_EVENT_RESULT_BYTES, MAX_FAILURE_FILES, MAX_FAILURE_SUMMARY_BYTES,
    MAX_LESSON_LINES, MAX_LESSON_PATHS, MAX_LESSON_TEXT_BYTES, OWN_FAILURE_PREFIX, check_failure,
    check_failure_event, check_lesson,
};
pub use pg_store::PgStore;
pub use schema::SCHEMA_NUMBER;
pub(crate) use store::Restored;
pub use store::{
    Blocker, Created, Error, Link, NewTask, NextFilter, NextTask, Note, NoteFilter, NoteSummary,
    Repo, RepoLimit, RestoreRows, Snapshot, SnapshotRow, Store, Task, TaskEnd,
};
pub use turso_store::{CheckpointTask, TursoStore};

/// Wraps `keyword` as a `LIKE` pattern that matches it literally anywhere.
pub(crate) fn contains_pattern(keyword: &str) -> String {
    let mut out = String::with_capacity(keyword.len() + 2);
    out.push('%');
    for c in keyword.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// How long a claim lasts, in seconds, when the caller names no length.
pub const DEFAULT_LEASE_SECS: i64 = 900;

/// The longest a claim, a renewal or a takeover may last, in seconds (8 hours).
pub const MAX_LEASE_SECS: i64 = 28_800;

/// How many `list_recent_notes`, `list_recent_failures` and `list_lessons_for` return when
/// no limit is given.
pub const DEFAULT_RECENT_NOTES_LIMIT: i64 = 20;
/// The most that these three return at once.
pub const MAX_RECENT_NOTES_LIMIT: i64 = 200;
/// How many characters of each body, author and kind `list_recent_notes` and
/// `list_last_notes` return.
pub const NOTE_START_CHARS: usize = 200;

/// The second at which a lease of `ttl` seconds taken at `now` ends.
pub(crate) fn lease_end(now: i64, ttl: i64) -> Result<i64, Error> {
    if ttl > MAX_LEASE_SECS {
        return Err(Error::Config(format!(
            "ttl must be at most {MAX_LEASE_SECS} seconds; renew the lease for longer work"
        )));
    }
    Ok(now.saturating_add(ttl))
}

/// The longest id of a new note or task, in bytes. A Postgres index cannot hold
/// an id much longer than this.
const MAX_ID_BYTES: usize = 1024;

/// The longest brief, in bytes.
const MAX_BRIEF_BYTES: usize = 32_768;

/// The longest name of a repo, a maker or an assignee, in bytes.
const MAX_NAME_BYTES: usize = 200;

fn invalid(message: String) -> Error {
    Error::Refused {
        code: "invalid".into(),
        message,
    }
}

/// Postgres cannot store U+0000, so neither backend does.
pub(crate) fn check_text(field: &str, value: &str) -> Result<(), Error> {
    if value.contains('\0') {
        return Err(invalid(format!("`{field}` must not contain U+0000")));
    }
    Ok(())
}

fn check_id(id: &str) -> Result<(), Error> {
    check_text("id", id)?;
    if id.len() > MAX_ID_BYTES {
        return Err(invalid(format!(
            "`id` must be at most {MAX_ID_BYTES} bytes, not {}",
            id.len()
        )));
    }
    Ok(())
}

pub(crate) fn check_note(note: &Note) -> Result<(), Error> {
    check_id(&note.id)?;
    check_text("author", &note.author)?;
    check_text("kind", &note.kind)?;
    check_text("body", &note.body)
}

pub(crate) fn check_task(id: &str, title: &str) -> Result<(), Error> {
    check_id(id)?;
    check_text("title", title)
}

fn check_length(field: &str, value: &str, max: usize) -> Result<(), Error> {
    if value.is_empty() || value.len() > max {
        return Err(invalid(format!(
            "`{field}` must be 1 to {max} bytes, not {}",
            value.len()
        )));
    }
    Ok(())
}

/// Checks a name such as `web` or `pc/alice`.
fn check_name(field: &str, name: &str) -> Result<(), Error> {
    check_length(field, name, MAX_NAME_BYTES)?;
    if name.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(invalid(format!(
            "`{field}` must not contain spaces or control characters"
        )));
    }
    if name.split('/').any(str::is_empty) {
        return Err(invalid(format!(
            "`{field}` must have text on both sides of a `/`"
        )));
    }
    Ok(())
}

pub(crate) fn check_new_task(new: &NewTask) -> Result<(), Error> {
    check_task(&new.id, &new.title)?;
    check_name("created_by", &new.created_by)?;
    if let Some(brief) = &new.brief {
        check_length("brief", brief, MAX_BRIEF_BYTES)?;
        check_text("brief", brief)?;
    }
    for (field, name) in [("repo", &new.repo), ("assignee", &new.assignee)] {
        if let Some(name) = name {
            check_name(field, name)?;
        }
    }
    links::check(new)
}

pub(crate) fn check_assignee(assignee: Option<&str>) -> Result<(), Error> {
    assignee.map_or(Ok(()), |name| check_name("assignee", name))
}

pub(crate) fn check_repo_limit(repo: &str, limit: Option<i64>) -> Result<(), Error> {
    check_name("repo", repo)?;
    limit.map_or(Ok(()), check_limit)
}

/// What a restore refuses in a board. Names are not checked: some may be from before
/// ADR 0060, and Turso must take them back.
pub(crate) fn check_board(board: &Snapshot) -> Result<(), Error> {
    let mut limits = board.repo_limits.iter();
    limits.try_for_each(|l| check_limit(l.max_claims))?;
    board.tasks.iter().try_for_each(check_stored)?;
    board.failures.iter().try_for_each(check_failure)?;
    board
        .failure_events
        .iter()
        .try_for_each(check_failure_event)?;
    board.lessons.iter().try_for_each(check_lesson)
}

/// Refuses a task as a reader sees it: what only a reader sees would be lost, or stored as
/// if it were a state.
fn check_stored(task: &Task) -> Result<(), Error> {
    let message = if task.state == "waiting" {
        "the state `waiting` is not stored; it follows from `links`"
    } else if !task.blocked_by.is_empty() {
        "the blockers of a task go in `links`, not in `blocked_by`"
    } else {
        return Ok(());
    };
    Err(invalid(message.into()))
}

fn check_limit(limit: i64) -> Result<(), Error> {
    check_not_negative("limit", limit)
}

/// How many rows a list gives at most.
fn list_limit(limit: Option<i64>) -> Result<i64, Error> {
    let limit = limit.unwrap_or(DEFAULT_RECENT_NOTES_LIMIT);
    check_limit(limit)?;
    if limit > MAX_RECENT_NOTES_LIMIT {
        return Err(invalid(format!(
            "`limit` must be at most {MAX_RECENT_NOTES_LIMIT}, not {limit}"
        )));
    }
    Ok(limit)
}

fn check_not_negative(field: &str, value: i64) -> Result<(), Error> {
    if value < 0 {
        return Err(invalid(format!("`{field}` must be 0 or more, not {value}")));
    }
    Ok(())
}

/// The `WHERE`, `ORDER BY` and `LIMIT` of `list_recent_notes` with `?` markers, the texts
/// for all but the last marker, and the limit. `id_order` follows `id`.
pub(crate) fn recent_notes<'a>(
    filter: &'a NoteFilter,
    id_order: &str,
) -> Result<(String, Vec<&'a str>, i64), Error> {
    let texts = [("author", &filter.author), ("kind", &filter.kind)];
    recent(&texts, filter.limit, id_order)
}

/// As [`recent_notes`], for `list_recent_failures`.
pub(crate) fn recent_failures<'a>(
    filter: &'a FailureFilter,
    id_order: &str,
) -> Result<(String, Vec<&'a str>, i64), Error> {
    recent(&[("task", &filter.task)], filter.limit, id_order)
}

fn recent<'a>(
    filters: &[(&str, &'a Option<String>)],
    limit: Option<i64>,
    id_order: &str,
) -> Result<(String, Vec<&'a str>, i64), Error> {
    let limit = list_limit(limit)?;
    let (mut conds, mut texts) = (Vec::new(), Vec::new());
    for (field, value) in filters {
        if let Some(value) = value {
            check_text(field, value)?;
            conds.push(format!("{field} = ?"));
            texts.push(value.as_str());
        }
    }
    let mut sql = String::new();
    if !conds.is_empty() {
        sql = format!(" WHERE {}", conds.join(" AND "));
    }
    sql.push_str(&format!(" ORDER BY ts DESC, id{id_order} DESC LIMIT ?"));
    Ok((sql, texts, limit))
}

/// The unfinished tasks by repo. What asks for them says `state NOT IN` in the same words,
/// or Turso does not use the index, and reads every task that has ever ended.
pub(crate) const UNFINISHED_INDEX: &str = "CREATE INDEX IF NOT EXISTS tasks_unfinished
     ON tasks (repo) WHERE state NOT IN ('done', 'failed', 'cancelled')";

/// The indexes `migrate` makes where they are missing. None is a schema step (ADR 0151).
/// Each comes with its table: a database that has the number is left as it is, also if a
/// table is missing. `last_note` is what the one of the notes is by: the task, and then its
/// last note first.
pub(crate) fn indexes(last_note: &str) -> [(&'static str, &'static str, String); 3] {
    [
        ("tasks", "tasks_unfinished", UNFINISHED_INDEX.to_owned()),
        // Without it, the events of one failure are found by reading those of all.
        (
            "failure_events",
            "failure_events_failure",
            "CREATE INDEX IF NOT EXISTS failure_events_failure ON failure_events (failure)"
                .to_owned(),
        ),
        (
            "notes",
            "notes_last_by_task",
            format!(
                "CREATE INDEX IF NOT EXISTS notes_last_by_task
                 ON notes ({last_note}) WHERE task IS NOT NULL"
            ),
        ),
    ]
}

/// Whether the task that a statement inserts is in a repo that is new beside others: one
/// that [`Store::list_repos`] did not give, while it gave another. For a `RETURNING`, where a
/// subquery may or may not see the new row, so that row is left out. "Another repo" is two
/// ranges: with `<>`, Turso reads every unfinished task, the repo's own too. It also reads
/// every match of a subquery in a `RETURNING`, so each one has `LIMIT 1`.
pub(crate) const NEW_REPO: &str = "tasks.repo IS NOT NULL
     AND NOT EXISTS (SELECT 1 FROM tasks t WHERE t.repo = tasks.repo AND t.id <> tasks.id
       AND t.state NOT IN ('done', 'failed', 'cancelled') LIMIT 1)
     AND NOT EXISTS (SELECT 1 FROM repo_limits l WHERE l.repo = tasks.repo LIMIT 1)
     AND (EXISTS (SELECT 1 FROM tasks t WHERE t.repo < tasks.repo
         AND t.state NOT IN ('done', 'failed', 'cancelled') LIMIT 1)
       OR EXISTS (SELECT 1 FROM tasks t WHERE t.repo > tasks.repo
         AND t.state NOT IN ('done', 'failed', 'cancelled') LIMIT 1)
       OR EXISTS (SELECT 1 FROM repo_limits l WHERE l.repo <> tasks.repo LIMIT 1))";

/// The answer to a create that wrote nothing because `stored` has the id. The fields
/// compared never change, so it does not matter when `stored` was read.
pub(crate) fn already_there(new: &NewTask, stored: Option<Task>) -> Result<Created, Error> {
    let Some(stored) = stored else {
        return Err(deleted_meanwhile());
    };
    let fields = [
        ("title", new.title == stored.title),
        ("brief", new.brief == stored.brief),
        ("repo", new.repo == stored.repo),
        (
            "created_by",
            stored.created_by.as_ref() == Some(&new.created_by),
        ),
    ];
    match fields.iter().find(|(_, same)| !same) {
        None => Ok(Created {
            created: false,
            new_repo: false,
        }),
        Some((field, _)) => Err(Error::Refused {
            code: "already_exists".into(),
            message: format!("a task with this `id` exists and has a different `{field}`"),
        }),
    }
}

/// The answer to a new task that was not written, although nothing is in its way any more.
pub(crate) fn deleted_meanwhile() -> Error {
    Error::Backend("the task or its links were deleted meanwhile".into())
}

/// Refuses to restore into a database that has rows.
pub(crate) fn check_empty(counts: [i64; 8]) -> Result<(), Error> {
    let [tasks, notes, limits, links, ends, failures, events, lessons] = counts;
    if counts == [0; 8] {
        return Ok(());
    }
    let count = |n: i64, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let mut has = format!("{} and {}", count(tasks, "task"), count(notes, "note"));
    for (n, what) in [
        (limits, "repo limit"),
        (links, "task link"),
        (ends, "task end"),
        (failures, "failure"),
        (events, "failure event"),
        (lessons, "lesson"),
    ] {
        if n > 0 {
            has += &format!(", and {}", count(n, what));
        }
    }
    Err(Error::Refused {
        code: "not_empty".into(),
        message: format!("the database is not empty: it has {has}"),
    })
}

/// What a restore gives if the database returns other rows than it was given.
pub(crate) fn not_as_written() -> Error {
    Error::Backend(
        "the database did not return the rows as they were written, so none were kept".into(),
    )
}

/// The most characters of an id or a name in a refusal.
const SHOWN_CHARS: usize = 100;

/// An id or a name that a caller sent, so it can be anything and as long as a request. It
/// is cut if it is long, and written as a Rust string if a reader could mistake it: if it
/// is empty or has a space, a blank character or one to escape. `harbormaster-mcp` has the
/// same rule, but for the blank characters.
fn shown(text: &str) -> String {
    let start: String = text.chars().take(SHOWN_CHARS).collect();
    let mut quoted = String::new();
    for c in format!("{start:?}").chars() {
        if blank(c) {
            quoted.extend(c.escape_unicode());
        } else {
            quoted.push(c);
        }
    }
    let plain = !start.is_empty() && !start.contains(' ') && quoted.len() == start.len() + 2;
    let cut = start.len() < text.len();
    let mut shown = if plain { start } else { quoted };
    if cut {
        shown.push_str(&format!("... ({} bytes)", text.len()));
    }
    shown
}

/// Characters that take space but show nothing, and that `Debug` leaves as they are.
fn blank(c: char) -> bool {
    matches!(
        c,
        '\u{2800}'
            | '\u{303f}'
            | '\u{13441}'
            | '\u{13442}'
            | '\u{1d159}'
            | '\u{1da7f}'
            | '\u{1da80}'
    )
}

/// The answer to a note for a task that does not exist.
pub(crate) fn no_such_task(id: &str) -> Error {
    Error::Refused {
        code: "no_such_task".into(),
        message: format!("there is no task {}", shown(id)),
    }
}

/// Whether a task for `assignee` is for `owner`: one for `pc` is for `pc` and `pc/alice`,
/// not for `pc2`. The claim statements of both backends have the same rule.
fn is_for(assignee: &str, owner: &str) -> bool {
    owner
        .strip_prefix(assignee)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `stored` if it is a task that a claim at `expected_version` could have had.
pub(crate) fn claimable(stored: Option<Task>, expected_version: i64) -> Option<Task> {
    stored.filter(|t| matches!(&*t.state, "open" | "waiting") && t.version == expected_version)
}

/// `stored` if it is a task that a takeover at `version` could have had.
pub(crate) fn lapsed(stored: Option<Task>, version: i64, now: i64) -> Option<Task> {
    stored.filter(|t| {
        t.state == "claimed" && t.version == version && t.lease_until.is_some_and(|end| end <= now)
    })
}

/// Refuses `task` to an `owner` whom it is not for.
pub(crate) fn check_is_for(task: &Task, owner: &str) -> Result<(), Error> {
    match &task.assignee {
        Some(assignee) if !is_for(assignee, owner) => Err(Error::Refused {
            code: "not_for_you".into(),
            message: format!(
                "{} is for {}, not {}",
                shown(&task.id),
                shown(assignee),
                shown(owner)
            ),
        }),
        _ => Ok(()),
    }
}

/// The claims of a repo that count against its limit.
pub(crate) struct Claims {
    pub(crate) limit: Option<i64>,
    pub(crate) claimed: i64,
    /// `None` if no claim has an end.
    pub(crate) next_end: Option<i64>,
}

/// Refuses a claim in a repo that is paused or has no place left.
pub(crate) fn check_room(repo: &str, claims: &Claims) -> Result<(), Error> {
    let message = match claims.limit {
        Some(0) => format!("{} is paused: its limit is 0", shown(repo)),
        Some(limit) if claims.claimed >= limit => {
            let claimed = claims.claimed;
            let full = format!(
                "{} is full: {claimed} claimed, the limit is {limit}",
                shown(repo)
            );
            match claims.next_end {
                Some(end) => format!("{full}; the next lease ends at {end}"),
                None => full,
            }
        }
        _ => return Ok(()),
    };
    Err(Error::Refused {
        code: "repo_full".into(),
        message,
    })
}

pub(crate) fn check_outcome(outcome: &str) -> Result<(), Error> {
    match outcome {
        "done" | "failed" => Ok(()),
        other => Err(Error::Config(format!(
            "a task outcome is `done` or `failed`, not `{other}`"
        ))),
    }
}
