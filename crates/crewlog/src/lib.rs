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
mod links;
mod new_mvcc;
mod pg_store;
mod readers;
mod schema;
mod store;
mod turso_store;

pub use db::{Db, connect};
pub use pg_store::PgStore;
pub use schema::SCHEMA_NUMBER;
pub use store::{
    Blocker, Created, Error, Failure, FailureEvent, FailureFile, Lesson, Link, NewTask, Note, Repo,
    RepoLimit, Snapshot, Store, Task, TaskEnd,
};
pub use turso_store::{CheckpointTask, TursoStore};

/// Encodes the files of a failure as a JSON array of objects. The database stores this
/// text; the files themselves stay outside.
pub(crate) fn encode_failure_files(files: &[FailureFile]) -> String {
    let mut out = String::from("[");
    for (i, file) in files.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"name\":");
        push_json_string(&mut out, &file.name);
        out.push_str(",\"hash\":");
        push_json_string(&mut out, &file.hash);
        out.push_str(",\"size\":");
        out.push_str(&file.size.to_string());
        out.push('}');
    }
    out.push(']');
    out
}

pub(crate) fn decode_failure_files(text: &str) -> Result<Vec<FailureFile>, String> {
    let mut p = JsonParser::new(text);
    p.ws();
    p.expect('[')?;
    p.ws();
    let mut files = Vec::new();
    if p.peek() == Some(']') {
        p.bump();
    } else {
        loop {
            p.ws();
            p.expect('{')?;
            p.ws();
            let (mut name, mut hash, mut size) = (None, None, None);
            if p.peek() != Some('}') {
                loop {
                    p.ws();
                    let key = p.string()?;
                    p.ws();
                    p.expect(':')?;
                    p.ws();
                    match key.as_str() {
                        "name" => name = Some(p.string()?),
                        "hash" => hash = Some(p.string()?),
                        "size" => size = Some(p.integer()?),
                        other => return Err(format!("unknown file field {other:?}")),
                    }
                    p.ws();
                    match p.bump() {
                        Some(',') => continue,
                        Some('}') => break,
                        _ => return Err("expected `,` or `}` in a file".into()),
                    }
                }
            } else {
                p.bump();
            }
            let name = name.ok_or_else(|| "a file has no name".to_owned())?;
            let hash = hash.ok_or_else(|| "a file has no hash".to_owned())?;
            let size = size.ok_or_else(|| "a file has no size".to_owned())?;
            files.push(FailureFile { name, hash, size });
            p.ws();
            match p.bump() {
                Some(',') => continue,
                Some(']') => break,
                _ => return Err("expected `,` or `]` in files".into()),
            }
        }
    }
    p.ws();
    if p.peek().is_some() {
        return Err("text after the files array".into());
    }
    Ok(files)
}

pub(crate) fn encode_paths(paths: &[String]) -> String {
    let mut out = String::from("[");
    for (i, path) in paths.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_string(&mut out, path);
    }
    out.push(']');
    out
}

pub(crate) fn decode_paths(text: &str) -> Result<Vec<String>, String> {
    let mut p = JsonParser::new(text);
    p.ws();
    p.expect('[')?;
    p.ws();
    let mut paths = Vec::new();
    if p.peek() == Some(']') {
        p.bump();
    } else {
        loop {
            p.ws();
            paths.push(p.string()?);
            p.ws();
            match p.bump() {
                Some(',') => continue,
                Some(']') => break,
                _ => return Err("expected `,` or `]` in paths".into()),
            }
        }
    }
    p.ws();
    if p.peek().is_some() {
        return Err("text after the paths array".into());
    }
    Ok(paths)
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

struct JsonParser<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, pos: 0 }
    }

    fn peek(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.bump();
        }
    }

    fn expect(&mut self, wanted: char) -> Result<(), String> {
        match self.bump() {
            Some(c) if c == wanted => Ok(()),
            other => Err(format!("expected {wanted:?}, got {other:?}")),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect('"')?;
        let mut out = String::new();
        loop {
            match self.bump() {
                Some('"') => return Ok(out),
                Some('\\') => match self.bump() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('/') => out.push('/'),
                    Some('b') => out.push('\u{08}'),
                    Some('f') => out.push('\u{0c}'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('u') => {
                        let mut code = self.hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            self.expect('\\')?;
                            self.expect('u')?;
                            let low = self.hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("bad surrogate pair".into());
                            }
                            code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                        }
                        let c = char::from_u32(code)
                            .ok_or_else(|| format!("bad character code {code:#x}"))?;
                        out.push(c);
                    }
                    other => return Err(format!("bad escape {other:?}")),
                },
                Some(c) if (c as u32) < 0x20 => {
                    return Err("control character in a JSON string".into());
                }
                Some(c) => out.push(c),
                None => return Err("a JSON string is not closed".into()),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut n = 0;
        for _ in 0..4 {
            let c = self.bump().ok_or_else(|| "short \\u escape".to_owned())?;
            let d = c.to_digit(16).ok_or_else(|| "bad \\u escape".to_owned())?;
            n = (n << 4) | d;
        }
        Ok(n)
    }

    fn integer(&mut self) -> Result<i64, String> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.bump();
        }
        let digits = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.bump();
        }
        if self.pos == digits {
            return Err("expected an integer".into());
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E')) {
            return Err("expected an integer".into());
        }
        self.text[start..self.pos]
            .parse()
            .map_err(|_| "integer out of range".into())
    }
}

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

/// The longest summary of a failure, in bytes.
pub const MAX_FAILURE_SUMMARY_BYTES: usize = 1024;
/// The most files a failure may name.
pub const MAX_FAILURE_FILES: usize = 32;
/// The longest text of a lesson, in bytes.
pub const MAX_LESSON_TEXT_BYTES: usize = 1000;
/// The most lines a lesson's text may have.
pub const MAX_LESSON_LINES: usize = 5;
/// What can happen to a failure after it is recorded.
pub const FAILURE_EVENTS: [&str; 5] = ["replayed", "rerun", "solved", "proof", "parked"];

/// Refuses a failure that the databases must not hold.
pub fn check_failure(failure: &Failure) -> Result<(), Error> {
    check_id(&failure.id)?;
    check_text("task", &failure.task)?;
    check_text("kind", &failure.kind)?;
    check_text("who", &failure.who)?;
    check_text("start_commit", &failure.start_commit)?;
    check_text("fingerprint", &failure.fingerprint)?;
    check_text("summary", &failure.summary)?;
    if failure.summary.len() > MAX_FAILURE_SUMMARY_BYTES {
        return Err(invalid(format!(
            "`summary` must be at most {MAX_FAILURE_SUMMARY_BYTES} bytes, not {}",
            failure.summary.len()
        )));
    }
    if failure.files.len() > MAX_FAILURE_FILES {
        return Err(invalid(format!(
            "a failure may have at most {MAX_FAILURE_FILES} files, not {}",
            failure.files.len()
        )));
    }
    for file in &failure.files {
        check_text("file name", &file.name)?;
        check_text("file hash", &file.hash)?;
        check_not_negative("size", file.size)?;
    }
    if let Some(parent) = &failure.parent {
        check_text("parent", parent)?;
    }
    Ok(())
}

/// Refuses an event whose `what` is not one of the five words, or whose text cannot be
/// stored.
pub fn check_failure_event(event: &FailureEvent) -> Result<(), Error> {
    check_text("failure", &event.failure)?;
    check_text("what", &event.what)?;
    check_text("by", &event.by)?;
    check_text("result", &event.result)?;
    if !FAILURE_EVENTS.contains(&event.what.as_str()) {
        return Err(invalid(format!(
            "`what` must be one of {}, not {:?}",
            FAILURE_EVENTS.join(", "),
            event.what
        )));
    }
    Ok(())
}

/// Refuses a lesson whose text is over 1,000 bytes or over 5 lines or cannot be stored, or
/// that has a count below 0.
pub fn check_lesson(lesson: &Lesson) -> Result<(), Error> {
    check_id(&lesson.id)?;
    check_text("failure", &lesson.failure)?;
    check_text("repository", &lesson.repository)?;
    for path in &lesson.paths {
        check_text("path", path)?;
    }
    check_text("text", &lesson.text)?;
    check_text("state", &lesson.state)?;
    if lesson.text.len() > MAX_LESSON_TEXT_BYTES {
        return Err(invalid(format!(
            "`text` must be at most {MAX_LESSON_TEXT_BYTES} bytes, not {}",
            lesson.text.len()
        )));
    }
    let lines = lesson.text.lines().count();
    if lines > MAX_LESSON_LINES {
        return Err(invalid(format!(
            "`text` must have at most {MAX_LESSON_LINES} lines, not {lines}"
        )));
    }
    check_not_negative("times_shown", lesson.times_shown)?;
    check_not_negative("times_failed_after", lesson.times_failed_after)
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

fn check_not_negative(field: &str, value: i64) -> Result<(), Error> {
    if value < 0 {
        return Err(invalid(format!("`{field}` must be 0 or more, not {value}")));
    }
    Ok(())
}

/// The unfinished tasks by repo. What asks for them says `state NOT IN` in the same words,
/// or Turso does not use the index, and reads every task that has ever ended.
pub(crate) const UNFINISHED_INDEX: &str = "CREATE INDEX IF NOT EXISTS tasks_unfinished
     ON tasks (repo) WHERE state NOT IN ('done', 'failed', 'cancelled')";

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
/// is empty or has a space or a character to escape. `harbormaster-mcp` has the same rule.
fn shown(text: &str) -> String {
    let start: String = text.chars().take(SHOWN_CHARS).collect();
    let quoted = format!("{start:?}");
    let plain = !start.is_empty() && !start.contains(' ') && quoted.len() == start.len() + 2;
    let cut = start.len() < text.len();
    let mut shown = if plain { start } else { quoted };
    if cut {
        shown.push_str(&format!("... ({} bytes)", text.len()));
    }
    shown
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
