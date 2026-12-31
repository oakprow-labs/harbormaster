//! The backup file: a whole board as text, one JSON object on each line, the same for
//! every database (ADR 0063).

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Read};
use std::iter;

use crewlog::{
    Failure, FailureEvent, FailureFile, Lesson, Note, RepoLimit, SCHEMA_NUMBER, Snapshot,
    SnapshotRow, SnapshotRows, Task, TaskEnd,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// The number in the first line. A file with another number is refused.
const FORMAT: i64 = 1;
/// The schema number from which there are backups (ADR 0062).
const FIRST_SCHEMA: i64 = 2;
/// The schema number from which a board has limits (ADR 0066).
const LIMITS_SCHEMA: i64 = 3;
/// The schema number from which a task can have blockers (ADR 0067).
const LINKS_SCHEMA: i64 = 4;
/// The schema number from which a board has records of ended tasks (ADR 0068).
const ENDS_SCHEMA: i64 = 6;
/// The schema number from which a board has failures, their events and lessons.
const FAILURES_SCHEMA: i64 = 7;
/// The highest version of a task in a file: 2^53, as far as every reader of JSON counts
/// exactly. Above the highest number the databases know there is no next claim. A restore
/// makes a version of `taken_at` in milliseconds, so that has a limit too.
const MAX_VERSION: i64 = 1 << 53;
/// How every backup begins.
const START: &[u8] = br#"{"backup":"#;
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Line {
    Backup(Header),
    Task(TaskRow),
    Note(NoteRow),
    RepoLimit(RepoLimitRow),
    TaskEnd(TaskEndRow),
    Failure(FailureRow),
    FailureEvent(FailureEventRow),
    Lesson(LessonRow),
    End(End),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    format: i64,
    schema: i64,
    made_by: String,
    taken_at: i64,
}

/// A column that is added later must be an `Option` or have a default, so that files
/// from before it can still be read.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskRow {
    id: String,
    title: String,
    state: String,
    owner: Option<String>,
    version: i64,
    lease_until: Option<i64>,
    repo: Option<String>,
    assignee: Option<String>,
    created_by: Option<String>,
    created_at: Option<i64>,
    updated_at: Option<i64>,
    brief: Option<String>,
    /// The ids of its blockers. The snapshot has them in `links`.
    #[serde(default)]
    blocked_by: Vec<String>,
}

/// As for `TaskRow`, a column that is added later must have a default.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteRow {
    id: String,
    ts: i64,
    author: String,
    kind: String,
    body: String,
    task: Option<String>,
    received_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RepoLimitRow {
    repo: String,
    max_claims: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskEndRow {
    task: String,
    version: i64,
    state: String,
    owner: Option<String>,
    ended_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FailureFileRow {
    name: String,
    hash: String,
    size: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FailureRow {
    id: String,
    task: String,
    claim_version: i64,
    kind: String,
    author: String,
    ts: i64,
    start_commit: String,
    fingerprint: String,
    summary: String,
    files: Vec<FailureFileRow>,
    parent: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FailureEventRow {
    id: String,
    failure: String,
    ts: i64,
    what: String,
    author: String,
    result: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LessonRow {
    id: String,
    failure: String,
    repo: String,
    paths: Vec<String>,
    text: String,
    state: String,
    times_shown: i64,
    times_failed_after: i64,
    test: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct End {
    tasks: usize,
    notes: usize,
    /// Files with schema 2 do not have it: there were no limits.
    #[serde(default)]
    repo_limits: usize,
    /// Files with a schema below 6 do not have it: nothing was reopened.
    #[serde(default)]
    task_ends: usize,
    /// Files with a schema below 7 do not have them: there was no failure memory.
    #[serde(default)]
    failures: usize,
    #[serde(default)]
    failure_events: usize,
    #[serde(default)]
    lessons: usize,
    checksum: String,
}

impl TaskRow {
    fn new(t: &Task, blocked_by: Vec<String>) -> Self {
        Self {
            id: t.id.clone(),
            title: t.title.clone(),
            state: t.state.clone(),
            owner: t.owner.clone(),
            version: t.version,
            lease_until: t.lease_until,
            repo: t.repo.clone(),
            assignee: t.assignee.clone(),
            created_by: t.created_by.clone(),
            created_at: t.created_at,
            updated_at: t.updated_at,
            brief: t.brief.clone(),
            blocked_by,
        }
    }
}

impl From<TaskRow> for Task {
    fn from(row: TaskRow) -> Self {
        let mut t = Task::new(row.id, row.title);
        t.state = row.state;
        t.owner = row.owner;
        t.version = row.version;
        t.lease_until = row.lease_until;
        t.repo = row.repo;
        t.assignee = row.assignee;
        t.created_by = row.created_by;
        t.created_at = row.created_at;
        t.updated_at = row.updated_at;
        t.brief = row.brief;
        t
    }
}

impl From<&Note> for NoteRow {
    fn from(n: &Note) -> Self {
        Self {
            id: n.id.clone(),
            ts: n.ts,
            author: n.author.clone(),
            kind: n.kind.clone(),
            body: n.body.clone(),
            task: n.task.clone(),
            received_at: n.received_at,
        }
    }
}

impl From<NoteRow> for Note {
    fn from(row: NoteRow) -> Self {
        let mut n = Note::new(row.id, row.ts, row.author, row.kind, row.body);
        n.task = row.task;
        n.received_at = row.received_at;
        n
    }
}

impl From<&RepoLimit> for RepoLimitRow {
    fn from(l: &RepoLimit) -> Self {
        Self {
            repo: l.repo.clone(),
            max_claims: l.max_claims,
        }
    }
}

impl From<RepoLimitRow> for RepoLimit {
    fn from(row: RepoLimitRow) -> Self {
        Self::new(row.repo, row.max_claims)
    }
}

impl From<&TaskEnd> for TaskEndRow {
    fn from(e: &TaskEnd) -> Self {
        Self {
            task: e.task.clone(),
            version: e.version,
            state: e.state.clone(),
            owner: e.owner.clone(),
            ended_at: e.ended_at,
        }
    }
}

impl From<TaskEndRow> for TaskEnd {
    fn from(row: TaskEndRow) -> Self {
        let mut e = TaskEnd::new(row.task, row.version, row.state);
        e.owner = row.owner;
        e.ended_at = row.ended_at;
        e
    }
}

impl From<&Failure> for FailureRow {
    fn from(f: &Failure) -> Self {
        Self {
            id: f.id.clone(),
            task: f.task.clone(),
            claim_version: f.claim_version,
            kind: f.kind.clone(),
            author: f.author.clone(),
            ts: f.ts,
            start_commit: f.start_commit.clone(),
            fingerprint: f.fingerprint.clone(),
            summary: f.summary.clone(),
            files: f
                .files
                .iter()
                .map(|file| FailureFileRow {
                    name: file.name.clone(),
                    hash: file.hash.clone(),
                    size: file.size,
                })
                .collect(),
            parent: f.parent.clone(),
        }
    }
}

impl From<FailureRow> for Failure {
    fn from(row: FailureRow) -> Self {
        let mut f = Failure::new(
            row.id,
            row.task,
            row.claim_version,
            row.kind,
            row.author,
            row.ts,
            row.summary,
        );
        f.start_commit = row.start_commit;
        f.fingerprint = row.fingerprint;
        f.files = row
            .files
            .into_iter()
            .map(|file| FailureFile::new(file.name, file.hash, file.size))
            .collect();
        f.parent = row.parent;
        f
    }
}

impl From<&FailureEvent> for FailureEventRow {
    fn from(e: &FailureEvent) -> Self {
        Self {
            id: e.id.clone(),
            failure: e.failure.clone(),
            ts: e.ts,
            what: e.what.clone(),
            author: e.author.clone(),
            result: e.result.clone(),
        }
    }
}

impl From<FailureEventRow> for FailureEvent {
    fn from(row: FailureEventRow) -> Self {
        Self::new(
            row.id,
            row.failure,
            row.ts,
            row.what,
            row.author,
            row.result,
        )
    }
}

impl From<&Lesson> for LessonRow {
    fn from(l: &Lesson) -> Self {
        Self {
            id: l.id.clone(),
            failure: l.failure.clone(),
            repo: l.repo.clone(),
            paths: l.paths.clone(),
            text: l.text.clone(),
            state: l.state.clone(),
            times_shown: l.times_shown,
            times_failed_after: l.times_failed_after,
            test: l.test.clone(),
        }
    }
}

impl From<LessonRow> for Lesson {
    fn from(row: LessonRow) -> Self {
        let mut l = Lesson::new(row.id, row.failure, row.repo, row.paths, row.text);
        l.state = row.state;
        l.times_shown = row.times_shown;
        l.times_failed_after = row.times_failed_after;
        l.test = row.test;
        l
    }
}

/// 64-bit FNV-1a. It finds damage; it does not stop someone who wants to deceive.
struct Checksum(u64);

impl Checksum {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn add(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn hex(&self) -> String {
        format!("{:016x}", self.0)
    }
}

/// The lines of the file, each with its newline. `taken_at` is the time in Unix seconds just
/// before the snapshot was read. A link is in the line of the task that waits, so one that is left of a
/// task without a row is not in the file.
pub fn lines(snapshot: &Snapshot, taken_at: i64) -> impl Iterator<Item = io::Result<String>> {
    let header = Line::Backup(Header {
        format: FORMAT,
        schema: SCHEMA_NUMBER,
        made_by: VERSION.into(),
        taken_at,
    });
    let mut blockers: HashMap<_, Vec<_>> = HashMap::new();
    for link in &snapshot.links {
        let of_task = blockers.entry(link.task.as_str()).or_default();
        of_task.push(link.blocker.clone());
    }
    let tasks = snapshot.tasks.iter().map(move |t| {
        let blocked_by = blockers.remove(t.id.as_str()).unwrap_or_default();
        Line::Task(TaskRow::new(t, blocked_by))
    });
    let notes = snapshot.notes.iter().map(|n| Line::Note(n.into()));
    let limits = snapshot.repo_limits.iter();
    let limits = limits.map(|l| Line::RepoLimit(l.into()));
    let ends = snapshot.task_ends.iter().map(|e| Line::TaskEnd(e.into()));
    let failures = snapshot.failures.iter().map(|f| Line::Failure(f.into()));
    let events = snapshot
        .failure_events
        .iter()
        .map(|e| Line::FailureEvent(e.into()));
    let lessons = snapshot.lessons.iter().map(|l| Line::Lesson(l.into()));
    let mut before_end = iter::once(header)
        .chain(tasks)
        .chain(notes)
        .chain(limits)
        .chain(ends)
        .chain(failures)
        .chain(events)
        .chain(lessons);
    let mut sum = Checksum::new();
    let mut ended = false;
    iter::from_fn(move || {
        let line = match before_end.next() {
            Some(line) => line,
            None if ended => return None,
            None => {
                ended = true;
                Line::End(End {
                    tasks: snapshot.tasks.len(),
                    notes: snapshot.notes.len(),
                    repo_limits: snapshot.repo_limits.len(),
                    task_ends: snapshot.task_ends.len(),
                    failures: snapshot.failures.len(),
                    failure_events: snapshot.failure_events.len(),
                    lessons: snapshot.lessons.len(),
                    checksum: sum.hex(),
                })
            }
        };
        let text = serde_json::to_string(&line).map(|json| json + "\n");
        if let Ok(text) = &text {
            sum.add(text.as_bytes());
        }
        Some(text.map_err(io::Error::from))
    })
}

/// What a backup file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Backup {
    /// The version of harbormaster that wrote the file.
    pub made_by: String,
    /// Unix seconds, by the clock of the server that wrote the file.
    pub taken_at: i64,
    pub snapshot: Snapshot,
}

/// Why a file was refused.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The file could not be read.
    Io(io::Error),
    /// The first line is not that of a backup.
    NotABackup,
    /// The file has a format this version does not know.
    Format { found: i64 },
    /// The board had a schema number this version does not know, or one from before there
    /// were backups.
    Schema { found: i64 },
    /// The file stops before its last line does.
    CutOff,
    /// Lines end with a carriage return and a newline.
    LineEndings,
    /// A line is not one that this version writes. The first line is number 1.
    BadLine { line: usize, reason: String },
    /// Two tasks, notes, failures, events or lessons have the same id.
    RepeatedId { line: usize, id: String },
    /// The last line gives other numbers of tasks and notes than the file has.
    Count {
        stated: (usize, usize),
        found: (usize, usize),
    },
    /// The last line gives another number of limits than the file has.
    RepoLimitCount { stated: usize, found: usize },
    /// The last line gives another number of records of ended tasks than the file has.
    TaskEndCount { stated: usize, found: usize },
    /// The last line gives another number of failures than the file has.
    FailureCount { stated: usize, found: usize },
    /// The last line gives another number of failure events than the file has.
    FailureEventCount { stated: usize, found: usize },
    /// The last line gives another number of lessons than the file has.
    LessonCount { stated: usize, found: usize },
    /// The contents were changed after the file was written.
    Checksum,
    /// Something follows the last line of the backup.
    AfterEnd,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "cannot read the backup: {e}"),
            Self::NotABackup => f.write_str("this is not a harbormaster backup"),
            Self::Format { found } => write!(
                f,
                "the backup has format {found}; this harbormaster reads format {FORMAT}"
            ),
            Self::Schema { found } => write!(
                f,
                "the backup has schema {found}; this harbormaster knows {FIRST_SCHEMA} to \
                 {SCHEMA_NUMBER}{}",
                if *found > SCHEMA_NUMBER {
                    "; use a newer one"
                } else {
                    ""
                }
            ),
            Self::CutOff => f.write_str("the backup is cut off: its last line is missing"),
            Self::LineEndings => f.write_str(
                "the backup's line endings were changed to CRLF; copy the original file \
                 without converting it",
            ),
            Self::BadLine { line, reason } => write!(f, "line {line} of the backup: {reason}"),
            Self::RepeatedId { line, id } => {
                write!(f, "line {line} of the backup: the id {id:?} is repeated")
            }
            Self::Count { stated, found } => write!(
                f,
                "the backup should have {} tasks and {} notes, but has {} and {}",
                stated.0, stated.1, found.0, found.1
            ),
            Self::RepoLimitCount { stated, found } => write!(
                f,
                "the backup should have {stated} repo limits, but has {found}"
            ),
            Self::TaskEndCount { stated, found } => write!(
                f,
                "the backup should have {stated} records of ended tasks, but has {found}"
            ),
            Self::FailureCount { stated, found } => write!(
                f,
                "the backup should have {stated} failures, but has {found}"
            ),
            Self::FailureEventCount { stated, found } => write!(
                f,
                "the backup should have {stated} failure events, but has {found}"
            ),
            Self::LessonCount { stated, found } => write!(
                f,
                "the backup should have {stated} lessons, but has {found}"
            ),
            Self::Checksum => {
                f.write_str("the backup is damaged: its contents do not match its checksum")
            }
            Self::AfterEnd => f.write_str("there is text after the end of the backup"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// As much of the first line as every format has.
#[derive(Deserialize)]
struct AnyHeader {
    backup: AnyFormat,
}

#[derive(Deserialize)]
struct AnyFormat {
    format: i64,
    schema: Option<i64>,
    #[serde(default)]
    made_by: String,
}

/// Puts the next line, with its newline, in `line`.
fn next_line(input: &mut impl BufRead, line: &mut Vec<u8>) -> Result<(), Error> {
    line.clear();
    input.read_until(b'\n', line)?;
    if !line.ends_with(b"\n") {
        return Err(Error::CutOff);
    }
    if line.ends_with(b"\r\n") {
        return Err(Error::LineEndings);
    }
    Ok(())
}

fn parse(line: &[u8], number: usize, made_by: &str) -> Result<Line, Error> {
    serde_json::from_slice(line).map_err(|e| {
        // serde_json counts lines from the start of this one.
        let position = format!(" at line {} column {}", e.line(), e.column());
        let text = e.to_string();
        let mut reason = text.strip_suffix(&position).unwrap_or(&text).to_owned();
        if made_by != VERSION {
            reason +=
                &format!(" (the backup was made by harbormaster {made_by:?}; this is {VERSION})");
        }
        Error::BadLine {
            line: number,
            reason,
        }
    })
}

fn too_high(line: usize, field: &str) -> Error {
    Error::BadLine {
        line,
        reason: format!("`{field}` is too high"),
    }
}

/// The error is what is wrong with them.
fn check_blockers(blocked_by: &[String], schema: i64) -> Result<(), String> {
    if schema < LINKS_SCHEMA && !blocked_by.is_empty() {
        return Err(format!("a board with schema {schema} has no `blocked_by`"));
    }
    let mut seen = HashSet::new();
    match blocked_by.iter().find(|id| !seen.insert(*id)) {
        Some(id) => Err(format!("`blocked_by` has {id:?} twice")),
        None => Ok(()),
    }
}

/// What a backup file holds, without its rows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Summary {
    pub made_by: String,
    pub taken_at: i64,
    pub schema: i64,
    pub tasks: usize,
    pub notes: usize,
    pub repo_limits: usize,
    pub task_ends: usize,
    pub failures: usize,
    pub failure_events: usize,
    pub lessons: usize,
    /// The latest time the file gives a task after a restore, or `taken_at` if later.
    pub latest_time: i64,
    /// Whether the rows are in the order of a snapshot, as this version writes them.
    pub in_order: bool,
}

/// Reads the lines of a backup one at a time, checking each before it is given.
pub struct Reader<R: BufRead> {
    input: R,
    line: Vec<u8>,
    number: usize,
    done: bool,
    made_by: String,
    taken_at: i64,
    schema: i64,
    task_ids: HashSet<String>,
    note_ids: HashSet<String>,
    limited: HashSet<String>,
    ended: HashSet<(String, i64)>,
    failure_ids: HashSet<String>,
    event_ids: HashSet<String>,
    lesson_ids: HashSet<String>,
    sum: Checksum,
    tasks: usize,
    notes: usize,
    repo_limits: usize,
    task_ends: usize,
    failures: usize,
    failure_events: usize,
    lessons: usize,
}

impl<R: BufRead> Reader<R> {
    /// A reader of the current format.
    pub fn new(input: R) -> Result<Self, Error> {
        Self::new_up_to(SCHEMA_NUMBER, input)
    }

    fn new_up_to(newest: i64, mut input: R) -> Result<Self, Error> {
        let mut line = Vec::new();
        let got = next_line(&mut input, &mut line);
        if !matches!(got, Err(Error::Io(_)))
            && !line.starts_with(START)
            && !START.starts_with(&line)
        {
            return Err(Error::NotABackup);
        }
        got?;
        let first: AnyHeader = serde_json::from_slice(&line).map_err(|_| Error::NotABackup)?;
        let AnyFormat {
            format,
            schema,
            made_by,
        } = first.backup;
        if format != FORMAT {
            return Err(Error::Format { found: format });
        }
        if let Some(found) = schema.filter(|s| !(FIRST_SCHEMA..=newest).contains(s)) {
            return Err(Error::Schema { found });
        }
        let Line::Backup(header) = parse(&line, 1, &made_by)? else {
            return Err(Error::NotABackup);
        };
        if header.taken_at > MAX_VERSION / 1000 {
            return Err(too_high(1, "taken_at"));
        }
        Ok(Self {
            input,
            line,
            number: 1,
            done: false,
            made_by: header.made_by,
            taken_at: header.taken_at,
            schema: header.schema,
            task_ids: HashSet::new(),
            note_ids: HashSet::new(),
            limited: HashSet::new(),
            ended: HashSet::new(),
            failure_ids: HashSet::new(),
            event_ids: HashSet::new(),
            lesson_ids: HashSet::new(),
            sum: Checksum::new(),
            tasks: 0,
            notes: 0,
            repo_limits: 0,
            task_ends: 0,
            failures: 0,
            failure_events: 0,
            lessons: 0,
        })
    }

    pub fn made_by(&self) -> &str {
        &self.made_by
    }

    pub fn taken_at(&self) -> i64 {
        self.taken_at
    }

    pub fn schema(&self) -> i64 {
        self.schema
    }

    pub fn line_number(&self) -> usize {
        self.number
    }

    fn step(&mut self) -> Option<Result<SnapshotRow, Error>> {
        self.sum.add(&self.line);
        if let Err(e) = next_line(&mut self.input, &mut self.line) {
            return Some(Err(e));
        }
        self.number += 1;
        let number = self.number;
        let line = match parse(&self.line, number, &self.made_by) {
            Ok(line) => line,
            Err(e) => return Some(Err(e)),
        };
        match line {
            Line::Backup(_) => Some(Err(Error::BadLine {
                line: number,
                reason: "a second `backup` line".into(),
            })),
            Line::Task(mut row) => {
                if row.version > MAX_VERSION {
                    return Some(Err(too_high(number, "version")));
                }
                let blocked_by = std::mem::take(&mut row.blocked_by);
                if let Err(reason) = check_blockers(&blocked_by, self.schema) {
                    return Some(Err(Error::BadLine {
                        line: number,
                        reason,
                    }));
                }
                if !self.task_ids.insert(row.id.clone()) {
                    return Some(Err(Error::RepeatedId {
                        line: number,
                        id: row.id,
                    }));
                }
                self.tasks += 1;
                Some(Ok(SnapshotRow::Task {
                    task: row.into(),
                    blocked_by,
                }))
            }
            Line::Note(row) => {
                if !self.note_ids.insert(row.id.clone()) {
                    return Some(Err(Error::RepeatedId {
                        line: number,
                        id: row.id,
                    }));
                }
                self.notes += 1;
                Some(Ok(SnapshotRow::Note(row.into())))
            }
            Line::RepoLimit(_) if self.schema < LIMITS_SCHEMA => Some(Err(Error::BadLine {
                line: number,
                reason: format!("a board with schema {} has no `repo_limit`", self.schema),
            })),
            Line::RepoLimit(row) if row.max_claims < 0 => Some(Err(Error::BadLine {
                line: number,
                reason: format!("`max_claims` must be 0 or more, not {}", row.max_claims),
            })),
            Line::RepoLimit(row) => {
                if !self.limited.insert(row.repo.clone()) {
                    return Some(Err(Error::BadLine {
                        line: number,
                        reason: format!("a second limit for the repo {:?}", row.repo),
                    }));
                }
                self.repo_limits += 1;
                Some(Ok(SnapshotRow::RepoLimit(row.into())))
            }
            Line::TaskEnd(_) if self.schema < ENDS_SCHEMA => Some(Err(Error::BadLine {
                line: number,
                reason: format!("a board with schema {} has no `task_end`", self.schema),
            })),
            Line::TaskEnd(row) if row.version > MAX_VERSION => {
                Some(Err(too_high(number, "version")))
            }
            Line::TaskEnd(row) => {
                if !self.ended.insert((row.task.clone(), row.version)) {
                    return Some(Err(Error::BadLine {
                        line: number,
                        reason: format!(
                            "a second `task_end` for the task {:?} at version {}",
                            row.task, row.version
                        ),
                    }));
                }
                self.task_ends += 1;
                Some(Ok(SnapshotRow::TaskEnd(row.into())))
            }
            Line::Failure(_) if self.schema < FAILURES_SCHEMA => Some(Err(Error::BadLine {
                line: number,
                reason: format!("a board with schema {} has no `failure`", self.schema),
            })),
            Line::Failure(row) => {
                let id = row.id.clone();
                let failure: Failure = row.into();
                if let Err(e) = crewlog::check_failure(&failure) {
                    return Some(Err(Error::BadLine {
                        line: number,
                        reason: e.to_string(),
                    }));
                }
                if !self.failure_ids.insert(id.clone()) {
                    return Some(Err(Error::RepeatedId { line: number, id }));
                }
                self.failures += 1;
                Some(Ok(SnapshotRow::Failure(failure)))
            }
            Line::FailureEvent(_) if self.schema < FAILURES_SCHEMA => Some(Err(Error::BadLine {
                line: number,
                reason: format!("a board with schema {} has no `failure_event`", self.schema),
            })),
            Line::FailureEvent(row) => {
                let event: FailureEvent = row.into();
                if let Err(e) = crewlog::check_failure_event(&event) {
                    return Some(Err(Error::BadLine {
                        line: number,
                        reason: e.to_string(),
                    }));
                }
                if !self.event_ids.insert(event.id.clone()) {
                    return Some(Err(Error::RepeatedId {
                        line: number,
                        id: event.id,
                    }));
                }
                self.failure_events += 1;
                Some(Ok(SnapshotRow::FailureEvent(event)))
            }
            Line::Lesson(_) if self.schema < FAILURES_SCHEMA => Some(Err(Error::BadLine {
                line: number,
                reason: format!("a board with schema {} has no `lesson`", self.schema),
            })),
            Line::Lesson(row) => {
                let id = row.id.clone();
                let lesson: Lesson = row.into();
                if let Err(e) = crewlog::check_lesson(&lesson) {
                    return Some(Err(Error::BadLine {
                        line: number,
                        reason: e.to_string(),
                    }));
                }
                if !self.lesson_ids.insert(id.clone()) {
                    return Some(Err(Error::RepeatedId { line: number, id }));
                }
                self.lessons += 1;
                Some(Ok(SnapshotRow::Lesson(lesson)))
            }
            Line::End(end) => {
                let stated = (end.tasks, end.notes);
                let found = (self.tasks, self.notes);
                if stated != found {
                    return Some(Err(Error::Count { stated, found }));
                }
                let (stated, found) = (end.repo_limits, self.repo_limits);
                if stated != found {
                    return Some(Err(Error::RepoLimitCount { stated, found }));
                }
                let (stated, found) = (end.task_ends, self.task_ends);
                if stated != found {
                    return Some(Err(Error::TaskEndCount { stated, found }));
                }
                let (stated, found) = (end.failures, self.failures);
                if stated != found {
                    return Some(Err(Error::FailureCount { stated, found }));
                }
                let (stated, found) = (end.failure_events, self.failure_events);
                if stated != found {
                    return Some(Err(Error::FailureEventCount { stated, found }));
                }
                let (stated, found) = (end.lessons, self.lessons);
                if stated != found {
                    return Some(Err(Error::LessonCount { stated, found }));
                }
                if end.checksum != self.sum.hex() {
                    return Some(Err(Error::Checksum));
                }
                let mut rest = Vec::new();
                if let Err(e) = (&mut self.input).take(1).read_to_end(&mut rest) {
                    return Some(Err(e.into()));
                }
                if !rest.is_empty() {
                    return Some(Err(Error::AfterEnd));
                }
                None
            }
        }
    }
}

impl<R: BufRead> Iterator for Reader<R> {
    type Item = Result<SnapshotRow, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let result = self.step();
        if !matches!(result, Some(Ok(_))) {
            self.done = true;
        }
        result
    }
}

/// Reads a whole backup file and checks it. Nothing of a file that fails a check is
/// returned.
pub fn read(input: impl BufRead) -> Result<Backup, Error> {
    read_up_to(SCHEMA_NUMBER, input)
}

/// `read` for a version that knows the schema numbers up to `newest`.
fn read_up_to(newest: i64, input: impl BufRead) -> Result<Backup, Error> {
    let reader = Reader::new_up_to(newest, input)?;
    let made_by = reader.made_by.clone();
    let taken_at = reader.taken_at;
    let mut snapshot = Snapshot::default();
    for row in reader {
        row?.add_to(&mut snapshot);
    }
    Ok(Backup {
        made_by,
        taken_at,
        snapshot,
    })
}

/// Checks a whole backup file without keeping its rows.
pub fn validate(input: impl BufRead) -> Result<Summary, Error> {
    validate_up_to(SCHEMA_NUMBER, input)
}

/// The order in which a snapshot gives rows of each kind.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum RowKey {
    Task(String),
    Note(i64, String),
    RepoLimit(String),
    TaskEnd(String, i64),
    Failure(String),
    FailureEvent(String, i64, String, String, String, String),
    Lesson(String),
}

fn validate_up_to(newest: i64, input: impl BufRead) -> Result<Summary, Error> {
    let mut reader = Reader::new_up_to(newest, input)?;
    let mut summary = Summary {
        made_by: reader.made_by.clone(),
        taken_at: reader.taken_at,
        schema: reader.schema,
        tasks: 0,
        notes: 0,
        repo_limits: 0,
        task_ends: 0,
        failures: 0,
        failure_events: 0,
        lessons: 0,
        latest_time: reader.taken_at,
        in_order: true,
    };
    let mut last: Option<RowKey> = None;
    #[allow(clippy::while_let_on_iterator)]
    while let Some(row) = reader.next() {
        let row = row?;
        if let Err(e) = row.check() {
            return Err(Error::BadLine {
                line: reader.line_number(),
                reason: e.to_string(),
            });
        }
        let key = match &row {
            SnapshotRow::Task { task, blocked_by } => {
                if !blocked_by.windows(2).all(|pair| pair[0] <= pair[1]) {
                    summary.in_order = false;
                }
                RowKey::Task(task.id.clone())
            }
            SnapshotRow::Note(n) => RowKey::Note(n.ts, n.id.clone()),
            SnapshotRow::RepoLimit(l) => RowKey::RepoLimit(l.repo.clone()),
            SnapshotRow::TaskEnd(e) => RowKey::TaskEnd(e.task.clone(), e.version),
            SnapshotRow::Failure(f) => RowKey::Failure(f.id.clone()),
            SnapshotRow::FailureEvent(e) => RowKey::FailureEvent(
                e.failure.clone(),
                e.ts,
                e.what.clone(),
                e.author.clone(),
                e.result.clone(),
                e.id.clone(),
            ),
            SnapshotRow::Lesson(l) => RowKey::Lesson(l.id.clone()),
            _ => unreachable!("a row this version does not know"),
        };
        if last.as_ref().is_some_and(|prev| key < *prev) {
            summary.in_order = false;
        }
        last = Some(key);
        match row {
            SnapshotRow::Task { task, .. } => {
                summary.tasks += 1;
                if task.state != "done" {
                    summary.latest_time = summary
                        .latest_time
                        .max(task.version.saturating_add(1) / 1000);
                }
            }
            SnapshotRow::Note(_) => summary.notes += 1,
            SnapshotRow::RepoLimit(_) => summary.repo_limits += 1,
            SnapshotRow::TaskEnd(_) => summary.task_ends += 1,
            SnapshotRow::Failure(_) => summary.failures += 1,
            SnapshotRow::FailureEvent(_) => summary.failure_events += 1,
            SnapshotRow::Lesson(_) => summary.lessons += 1,
            _ => unreachable!("a row this version does not know"),
        }
    }
    Ok(summary)
}

async fn put_line<W: AsyncWrite + Unpin>(
    write: &mut W,
    sum: &mut Checksum,
    line: &Line,
) -> io::Result<()> {
    let mut text = serde_json::to_string(line).map_err(io::Error::other)?;
    text.push('\n');
    sum.add(text.as_bytes());
    write.write_all(text.as_bytes()).await
}

/// Writes a backup as rows arrive, in the same bytes as [`lines`].
pub async fn stream(
    mut rows: SnapshotRows,
    taken_at: i64,
    write: &mut (impl AsyncWrite + Unpin),
) -> io::Result<()> {
    let mut sum = Checksum::new();
    let (mut tasks, mut notes, mut repo_limits, mut task_ends) = (0, 0, 0, 0);
    let (mut failures, mut failure_events, mut lessons) = (0, 0, 0);
    let header = Line::Backup(Header {
        format: FORMAT,
        schema: SCHEMA_NUMBER,
        made_by: VERSION.into(),
        taken_at,
    });
    put_line(write, &mut sum, &header).await?;
    while let Some(row) = rows.next().await {
        let row = row.map_err(|e| io::Error::other(e.to_string()))?;
        let line = match row {
            SnapshotRow::Task { task, blocked_by } => {
                tasks += 1;
                Line::Task(TaskRow::new(&task, blocked_by))
            }
            SnapshotRow::Note(n) => {
                notes += 1;
                Line::Note((&n).into())
            }
            SnapshotRow::RepoLimit(l) => {
                repo_limits += 1;
                Line::RepoLimit((&l).into())
            }
            SnapshotRow::TaskEnd(e) => {
                task_ends += 1;
                Line::TaskEnd((&e).into())
            }
            SnapshotRow::Failure(f) => {
                failures += 1;
                Line::Failure((&f).into())
            }
            SnapshotRow::FailureEvent(e) => {
                failure_events += 1;
                Line::FailureEvent((&e).into())
            }
            SnapshotRow::Lesson(l) => {
                lessons += 1;
                Line::Lesson((&l).into())
            }
            _ => unreachable!("a row this version does not know"),
        };
        put_line(write, &mut sum, &line).await?;
    }
    let end = Line::End(End {
        tasks,
        notes,
        repo_limits,
        task_ends,
        failures,
        failure_events,
        lessons,
        checksum: sum.hex(),
    });
    let mut text = serde_json::to_string(&end).map_err(io::Error::other)?;
    text.push('\n');
    write.write_all(text.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A later version, which knows one more schema number than this one.
    #[test]
    fn a_later_version_reads_what_this_one_wrote() {
        let mut board = Snapshot::default();
        board.tasks.push(Task::new("t", "work"));
        let now: String = lines(&board, 5).map(Result::unwrap).collect();
        let backup = read_up_to(SCHEMA_NUMBER + 1, now.as_bytes()).unwrap();
        assert_eq!(backup.snapshot, board);

        let newer = now.replacen(
            &format!("\"schema\":{SCHEMA_NUMBER}"),
            &format!("\"schema\":{}", SCHEMA_NUMBER + 1),
            1,
        );
        // Past the number, so the changed header is met only by the checksum.
        let e = read_up_to(SCHEMA_NUMBER + 1, newer.as_bytes()).unwrap_err();
        assert!(matches!(e, Error::Checksum), "{e:?}");
        let e = read(newer.as_bytes()).unwrap_err();
        assert!(matches!(e, Error::Schema { found } if found == SCHEMA_NUMBER + 1));
    }
}
