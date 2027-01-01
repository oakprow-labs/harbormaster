use std::fmt::Display;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use crewlog::{DEFAULT_LEASE_SECS, Error, NewTask, Note, Repo, Snapshot, Store, Task};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, BufWriter,
};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::tokens::Name;
use crate::{Access, Tokens, WriterQueue, backup, hint};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    /// The first line of a connection to a server with tokens, where it is read by
    /// [`machine_of`]. Without them any token will do, so it is not looked at.
    Authenticate {
        #[serde(default, rename = "token")]
        _token: IgnoredAny,
    },
    InsertNote {
        id: String,
        ts: i64,
        author: String,
        kind: String,
        body: String,
    },
    InsertNoteFenced {
        id: String,
        ts: i64,
        author: String,
        kind: String,
        body: String,
        task: String,
        owner: String,
        version: i64,
    },
    InsertNoteOnTask(NoteOnTask),
    ListNotes(NotesOfTask),
    GetNote {
        id: String,
    },
    CountNotes,
    SearchNotes {
        keyword: String,
    },
    SearchNotesPattern {
        pattern: String,
    },
    InsertTask {
        id: String,
        title: String,
    },
    CreateTask(CreateTask),
    GetTask {
        id: String,
    },
    /// `claim_task_leased` is the name under which `0.1.0-alpha.1` accepts a `ttl`.
    #[serde(alias = "claim_task_leased")]
    ClaimTask {
        id: String,
        owner: String,
        expected_version: i64,
        #[serde(default)]
        ttl: Option<i64>,
        #[serde(default)]
        shows_brief: Option<bool>,
    },
    RenewLease {
        id: String,
        owner: String,
        version: i64,
        ttl: i64,
    },
    ReclaimExpired {
        id: String,
        owner: String,
        version: i64,
        ttl: i64,
        #[serde(default)]
        shows_brief: Option<bool>,
    },
    ListTasks {
        #[serde(default)]
        state: Option<String>,
    },
    FinishTask {
        id: String,
        owner: String,
        version: i64,
        outcome: String,
    },
    ReleaseTask {
        id: String,
        owner: String,
        version: i64,
    },
    AssignTask(AssignTask),
    RemoveBlocker(RemoveBlocker),
    CancelTask(TaskAtVersion),
    ReopenTask(TaskAtVersion),
    SetRepoLimit(SetRepoLimit),
    ListRepos(ListRepos),
    Backup,
}

impl Request {
    /// The names this request writes, which a token must match (ADR 0200). Every request and
    /// every field is listed, with no `..`, so that a new one does not compile until it is
    /// decided whether it holds a name.
    fn names(&self) -> [Option<Name<'_>>; 2] {
        use Request::*;
        match self {
            InsertNote {
                author,
                id: _,
                ts: _,
                kind: _,
                body: _,
            }
            | InsertNoteOnTask(NoteOnTask {
                author,
                id: _,
                ts: _,
                kind: _,
                body: _,
                task: _,
            }) => [Some(Name::Author(author)), None],
            InsertNoteFenced {
                author,
                owner,
                id: _,
                ts: _,
                kind: _,
                body: _,
                task: _,
                version: _,
            } => [Some(Name::Author(author)), Some(Name::Owner(owner))],
            CreateTask(self::CreateTask {
                created_by,
                id: _,
                title: _,
                brief: _,
                repo: _,
                assignee: _,
                blocked_by: _,
            }) => [Some(Name::CreatedBy(created_by)), None],
            ClaimTask {
                owner,
                id: _,
                expected_version: _,
                ttl: _,
                shows_brief: _,
            }
            | RenewLease {
                owner,
                id: _,
                version: _,
                ttl: _,
            }
            | ReclaimExpired {
                owner,
                id: _,
                version: _,
                ttl: _,
                shows_brief: _,
            }
            | FinishTask {
                owner,
                id: _,
                version: _,
                outcome: _,
            }
            | ReleaseTask {
                owner,
                id: _,
                version: _,
            } => [Some(Name::Owner(owner)), None],
            InsertTask { id: _, title: _ }
            | AssignTask(self::AssignTask {
                id: _,
                assignee: _,
                expected_version: _,
            })
            | RemoveBlocker(self::RemoveBlocker { id: _, blocker: _ })
            | CancelTask(TaskAtVersion {
                id: _,
                expected_version: _,
            })
            | ReopenTask(TaskAtVersion {
                id: _,
                expected_version: _,
            })
            | SetRepoLimit(self::SetRepoLimit { repo: _, limit: _ })
            | Authenticate { _token: _ }
            | ListNotes(NotesOfTask { task: _ })
            | GetNote { id: _ }
            | CountNotes
            | SearchNotes { keyword: _ }
            | SearchNotesPattern { pattern: _ }
            | GetTask { id: _ }
            | ListTasks { state: _ }
            | ListRepos(self::ListRepos {})
            | Backup => [None, None],
        }
    }
}

/// Refuses a field it does not know, as `CreateTask` does (ADR 0076). So a sender that
/// adds `owner` and `version` gets an error, not a note without the check.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteOnTask {
    id: String,
    ts: i64,
    author: String,
    kind: String,
    body: String,
    task: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NotesOfTask {
    task: String,
}

/// Refuses a field it does not know, unlike the older requests above: a caller must not
/// be told that its task was made when part of it was dropped (ADR 0076).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateTask {
    id: String,
    title: String,
    created_by: String,
    brief: Option<String>,
    repo: Option<String>,
    assignee: Option<String>,
    blocked_by: Option<Vec<String>>,
}

impl From<CreateTask> for NewTask {
    fn from(t: CreateTask) -> Self {
        let mut new = NewTask::new(t.id, t.title, t.created_by);
        new.brief = t.brief;
        new.repo = t.repo;
        new.assignee = t.assignee;
        new.blocked_by = t.blocked_by.unwrap_or_default();
        new
    }
}

/// Refuses a field it does not know, as `CreateTask` does. `assignee` must be there, and
/// null is anyone: a sender that forgot it must not open the task to everyone.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AssignTask {
    id: String,
    /// Serde takes a missing `Option` for `None`, unless the field names its function.
    #[serde(deserialize_with = "Option::deserialize")]
    assignee: Option<String>,
    expected_version: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveBlocker {
    id: String,
    blocker: String,
}

/// What `cancel_task` and `reopen_task` take. Refuses a field it does not know, as
/// `CreateTask` does.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskAtVersion {
    id: String,
    expected_version: i64,
}

/// Refuses a field it does not know, as `CreateTask` does. `limit` must be there, and null
/// is no limit: a sender that forgot it must not lift the limit.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetRepoLimit {
    repo: String,
    #[serde(deserialize_with = "Option::deserialize")]
    limit: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListRepos {}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn checked_ttl(ttl: i64) -> Result<i64, Error> {
    if ttl < 0 {
        return Err(Error::Config("ttl must not be negative".into()));
    }
    Ok(ttl)
}

/// Whether the task may be claimed or taken over: one with a brief is refused to a
/// client that does not show briefs (ADR 0078). A brief never changes, so this may be
/// asked before the claim. False if there is no such task: one made since could have a
/// brief.
async fn may_hand_out(q: &WriterQueue, id: &str, shows_brief: Option<bool>) -> Result<bool, Error> {
    if shows_brief == Some(true) {
        return Ok(true);
    }
    let task = q.store().get_task(id).await?;
    if task.as_ref().is_some_and(|t| t.brief.is_some()) {
        return Err(Error::Refused {
            code: "brief_not_shown".into(),
            message: format!(
                "{id} has a brief that this client cannot show; upgrade harbormaster-mcp"
            ),
        });
    }
    Ok(task.is_some())
}

/// Asks whether a repo that is new beside others is spelled right. Its task is made by then,
/// so a list that cannot be read is no error.
async fn spelling_hint(q: &WriterQueue, repo: &str) -> Option<String> {
    let listed = q.store().list_repos(now()).await.ok()?;
    let others: Vec<_> = listed
        .iter()
        .map(|r| r.repo.as_str())
        .filter(|name| *name != repo)
        .collect();
    hint::about(repo, "has no limit and no other unfinished task", &others)
}

fn lease_json(key: &str, granted: bool, now: i64, ttl: i64) -> Value {
    let mut reply = json!({ key: granted });
    if granted {
        reply["lease_until"] = now.saturating_add(ttl).into();
    }
    reply
}

fn note_json(n: &Note) -> Value {
    json!({"id": n.id, "ts": n.ts, "author": n.author, "kind": n.kind, "body": n.body,
        "task": n.task, "received_at": n.received_at})
}

/// A task as `list_tasks` shows it: a brief can be long, so only `get_task` has it.
fn listed_json(t: &Task) -> Value {
    let blockers = t.blocked_by.iter();
    let blockers = blockers.map(|b| json!({"id": b.id, "state": b.state}));
    json!({"id": t.id, "title": t.title, "state": t.state, "owner": t.owner,
        "version": t.version, "lease_until": t.lease_until, "repo": t.repo,
        "assignee": t.assignee, "created_by": t.created_by,
        "created_at": t.created_at, "updated_at": t.updated_at,
        "blocked_by": blockers.collect::<Vec<_>>()})
}

fn task_json(t: &Task) -> Value {
    let mut task = listed_json(t);
    task["brief"] = json!(t.brief);
    task
}

fn repo_json(r: &Repo) -> Value {
    json!({"repo": r.repo, "limit": r.limit, "claimed": r.claimed})
}

/// How much of a list is written, in bytes, before other tasks get a turn.
const TURN: usize = 64 * 1024;

/// Writes a piece and clears it, in turns of [`TURN`] bytes when one row is much
/// larger than that.
async fn write_piece<W: AsyncWrite + Unpin>(
    write: &mut W,
    piece: &mut String,
) -> std::io::Result<()> {
    let size = if piece.len() <= 2 * TURN {
        2 * TURN
    } else {
        TURN
    };
    for (i, chunk) in piece.as_bytes().chunks(size).enumerate() {
        if i > 0 {
            tokio::task::yield_now().await;
        }
        write.write_all(chunk).await?;
    }
    piece.clear();
    Ok(())
}

/// Writes `{"<name>":[<rows>]}` and its newline in pieces of about [`TURN`] bytes,
/// giving other tasks a turn between pieces. A list can be as long as the board, and
/// writing one in a single turn would hold up the other connections, while building
/// the whole line first would hold the whole reply in memory (ADR 0089).
async fn write_list<T, W: AsyncWrite + Unpin>(
    write: &mut W,
    name: &str,
    rows: &[T],
    json: fn(&T) -> Value,
) -> std::io::Result<()> {
    let mut piece = format!("{{\"{name}\":[");
    for (i, row) in rows.iter().enumerate() {
        if i > 0 && piece.len() >= TURN {
            write_piece(write, &mut piece).await?;
            tokio::task::yield_now().await;
        }
        if i > 0 {
            piece.push(',');
        }
        piece += &json(row).to_string();
    }
    piece += "]}\n";
    write_piece(write, &mut piece).await
}

fn error_json(e: &Error) -> Value {
    let mut reply = json!({"error": e.to_string()});
    if let Error::Refused { code, .. } = e {
        reply["code"] = code.as_str().into();
    }
    reply
}

enum Reply {
    Line(Value),
    // Each list is one line, with its newline, written in pieces as it is made.
    ListNotes(Vec<Note>),
    ListTasks(Vec<Task>),
    ListRepos(Vec<Repo>),
    /// The backup file itself, the only reply with more than one line. The board was
    /// read at the given time.
    Board(Snapshot, i64),
    /// To `authenticate` as a later line, or to a server without tokens.
    Authenticate,
}

async fn handle(q: &WriterQueue, req: Request) -> Result<Reply, Error> {
    Ok(Reply::Line(match req {
        Request::Authenticate { .. } => return Ok(Reply::Authenticate),
        Request::InsertNote {
            id,
            ts,
            author,
            kind,
            body,
        } => {
            q.insert_note(&Note::new(id, ts, author, kind, body), now())
                .await?;
            json!({"ok": true})
        }
        Request::InsertNoteFenced {
            id,
            ts,
            author,
            kind,
            body,
            task,
            owner,
            version,
        } => {
            let note = Note::new(id, ts, author, kind, body);
            json!({"written": q.insert_note_fenced(&note, &task, &owner, version, now()).await?})
        }
        Request::InsertNoteOnTask(n) => {
            let note = Note::new(n.id, n.ts, n.author, n.kind, n.body);
            q.insert_note_on_task(&note, &n.task, now()).await?;
            json!({"ok": true})
        }
        Request::ListNotes(NotesOfTask { task }) => {
            return Ok(Reply::ListNotes(q.store().list_notes(&task).await?));
        }
        Request::GetNote { id } => {
            json!({"note": q.store().get_note(&id).await?.as_ref().map(note_json)})
        }
        Request::CountNotes => json!({"count": q.store().count_notes().await?}),
        Request::SearchNotes { keyword } => {
            return Ok(Reply::ListNotes(q.store().search_notes(&keyword).await?));
        }
        Request::SearchNotesPattern { pattern } => {
            return Ok(Reply::ListNotes(
                q.store().search_notes_pattern(&pattern).await?,
            ));
        }
        Request::InsertTask { id, title } => {
            q.insert_task(&id, &title, now()).await?;
            json!({"ok": true})
        }
        Request::CreateTask(task) => {
            let task = NewTask::from(task);
            let made = q.create_task(&task, now()).await?;
            let mut reply = json!({"created": made.created});
            if made.new_repo
                && let Some(repo) = &task.repo
                && let Some(hint) = spelling_hint(q, repo).await
            {
                reply["hint"] = hint.into();
            }
            reply
        }
        Request::GetTask { id } => {
            json!({"task": q.store().get_task(&id).await?.as_ref().map(task_json)})
        }
        Request::ClaimTask {
            id,
            owner,
            expected_version,
            ttl,
            shows_brief,
        } => {
            let ttl = checked_ttl(ttl.unwrap_or(DEFAULT_LEASE_SECS))?;
            let allowed = may_hand_out(q, &id, shows_brief).await?;
            let now = now();
            let claimed = allowed
                && q.claim_task_leased(&id, &owner, expected_version, now, ttl)
                    .await?;
            lease_json("claimed", claimed, now, ttl)
        }
        Request::RenewLease {
            id,
            owner,
            version,
            ttl,
        } => {
            let (ttl, now) = (checked_ttl(ttl)?, now());
            let extended = q.renew_lease(&id, &owner, version, now, ttl).await?;
            lease_json("extended", extended, now, ttl)
        }
        Request::ReclaimExpired {
            id,
            owner,
            version,
            ttl,
            shows_brief,
        } => {
            let ttl = checked_ttl(ttl)?;
            let allowed = may_hand_out(q, &id, shows_brief).await?;
            let now = now();
            let reclaimed = allowed && q.reclaim_expired(&id, &owner, version, now, ttl).await?;
            lease_json("reclaimed", reclaimed, now, ttl)
        }
        Request::ListTasks { state } => {
            return Ok(Reply::ListTasks(
                q.store().list_tasks(state.as_deref()).await?,
            ));
        }
        Request::FinishTask {
            id,
            owner,
            version,
            outcome,
        } => {
            json!({"finished": q.finish_task(&id, &owner, version, now(), &outcome).await?})
        }
        Request::ReleaseTask { id, owner, version } => {
            json!({"released": q.release_task(&id, &owner, version, now()).await?})
        }
        Request::AssignTask(t) => {
            let to = t.assignee.as_deref();
            json!({"assigned": q.assign_task(&t.id, to, t.expected_version, now()).await?})
        }
        Request::RemoveBlocker(RemoveBlocker { id, blocker }) => {
            json!({"removed": q.remove_blocker(&id, &blocker).await?})
        }
        Request::CancelTask(t) => {
            json!({"cancelled": q.cancel_task(&t.id, t.expected_version, now()).await?})
        }
        Request::ReopenTask(t) => {
            json!({"reopened": q.reopen_task(&t.id, t.expected_version, now()).await?})
        }
        Request::SetRepoLimit(l) => {
            q.set_repo_limit(&l.repo, l.limit).await?;
            json!({"ok": true})
        }
        Request::ListRepos(ListRepos {}) => {
            return Ok(Reply::ListRepos(q.store().list_repos(now()).await?));
        }
        Request::Backup => {
            let taken_at = now();
            return Ok(Reply::Board(q.store().snapshot().await?, taken_at));
        }
    }))
}

async fn send(reply: Reply, write: &mut OwnedWriteHalf) -> std::io::Result<()> {
    match reply {
        Reply::Line(value) => write.write_all(format!("{value}\n").as_bytes()).await,
        Reply::Authenticate => {
            let none = json!({"ok": true, "machine": null});
            write.write_all(format!("{none}\n").as_bytes()).await
        }
        Reply::ListNotes(rows) => write_list(write, "notes", &rows, note_json).await,
        Reply::ListTasks(rows) => write_list(write, "tasks", &rows, listed_json).await,
        Reply::ListRepos(rows) => write_list(write, "repos", &rows, repo_json).await,
        Reply::Board(board, taken_at) => {
            let mut write = BufWriter::new(write);
            for line in backup::lines(&board, taken_at) {
                write.write_all(line?.as_bytes()).await?;
            }
            write.flush().await
        }
    }
}

/// Carries out `req`, unless it writes a name that `machine`'s token does not allow.
/// `machine` is `None` on a server without tokens, where any name will do.
async fn serve_request(
    q: &WriterQueue,
    req: Request,
    machine: Option<&str>,
) -> Result<Reply, Error> {
    if let Some(machine) = machine {
        for name in req.names().into_iter().flatten() {
            name.check(machine)?;
        }
    }
    handle(q, req).await
}

/// The reply to `line`, and whether to close the connection after it: a line
/// that is neither empty nor JSON means the peer speaks another protocol.
async fn answer(q: &WriterQueue, line: &str, machine: Option<&str>) -> (Reply, bool) {
    match serde_json::from_str::<Request>(line) {
        Ok(req) => {
            let reply = serve_request(q, req, machine).await;
            (reply.unwrap_or_else(|e| Reply::Line(error_json(&e))), false)
        }
        Err(e) => {
            let close = !line.is_empty() && serde_json::from_str::<IgnoredAny>(line).is_err();
            let error = json!({"error": format!("bad request: {e}")});
            (Reply::Line(error), close)
        }
    }
}

/// How long input is still read and discarded before a closing connection is dropped.
const DRAIN: Duration = Duration::from_secs(1);

/// Ends our side and discards what the peer still sends: dropping a socket with
/// unread input resets it, which can lose the last reply.
async fn close(
    mut read: BufReader<OwnedReadHalf>,
    mut write: OwnedWriteHalf,
    mut stop: watch::Receiver<()>,
) {
    if write.shutdown().await.is_err() {
        return;
    }
    let mut sink = tokio::io::sink();
    tokio::select! {
        _ = stop.changed() => {}
        _ = tokio::time::timeout(DRAIN, tokio::io::copy_buf(&mut read, &mut sink)) => {}
    }
}

/// The longest request line the server reads, in bytes, without the newline.
pub const MAX_LINE_BYTES: usize = 1 << 20;

enum Line {
    Text(String),
    TooLong,
    NotUtf8(std::str::Utf8Error),
    Closed,
}

/// Reads one line, keeping at most `MAX_LINE_BYTES` of it; a longer line is
/// skipped to its newline and reported as `TooLong`.
async fn read_line(reader: &mut (impl AsyncBufRead + Unpin)) -> std::io::Result<Line> {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            return Ok(if line.is_empty() && !too_long {
                Line::Closed
            } else {
                finish(line, too_long)
            });
        }
        let (take, found) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (i, true),
            None => (chunk.len(), false),
        };
        if !too_long {
            if line.len() + take > MAX_LINE_BYTES + 1 {
                too_long = true;
                line.clear();
            } else {
                line.extend_from_slice(&chunk[..take]);
            }
        }
        reader.consume(take + usize::from(found));
        if found {
            return Ok(finish(line, too_long));
        }
    }
}

fn finish(mut line: Vec<u8>, too_long: bool) -> Line {
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    if too_long || line.len() > MAX_LINE_BYTES {
        return Line::TooLong;
    }
    match String::from_utf8(line) {
        Ok(text) => Line::Text(text),
        Err(e) => Line::NotUtf8(e.utf8_error()),
    }
}

/// The longest first line of a connection to a server with tokens, its newline included.
const FIRST_LINE_BYTES: usize = 8 * 1024;

/// How long such a connection has, in all, to send that line.
const FIRST_LINE_WAIT: Duration = Duration::from_secs(5);

/// The only answer to a connection that has shown no token. It repeats nothing.
const UNAUTHORIZED: &str = "this server needs a token: upgrade this program and set \
    HARBORMASTER_TOKEN_FILE to the file that holds its token";

/// The first line without its newline, or `None` if it does not end within
/// [`FIRST_LINE_BYTES`].
async fn first_line(reader: &mut BufReader<OwnedReadHalf>) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let mut limited = reader.take(FIRST_LINE_BYTES as u64);
    limited.read_until(b'\n', &mut line).await?;
    Ok((line.pop() == Some(b'\n')).then_some(line))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    op: String,
    token: String,
}

/// The machine whose token `line` shows. Why a line is refused is not told: the parser's
/// message would repeat what was sent.
fn machine_of<'a>(tokens: &'a Tokens, line: &[u8]) -> Option<&'a str> {
    // Serde also reads a struct from an array.
    if !line.trim_ascii_start().starts_with(b"{") {
        return None;
    }
    let hello: Hello = serde_json::from_slice(line).ok()?;
    if hello.op != "authenticate" {
        return None;
    }
    tokens.machine(&hello.token)
}

/// Waits for the token and answers it with its machine, which is `None` if the connection
/// showed none.
async fn greet<'a>(
    tokens: &'a Tokens,
    reader: &mut BufReader<OwnedReadHalf>,
    write: &mut OwnedWriteHalf,
) -> std::io::Result<Option<&'a str>> {
    let line = match tokio::time::timeout(FIRST_LINE_WAIT, first_line(reader)).await {
        Ok(line) => line?,
        Err(_) => None,
    };
    let machine = line.and_then(|line| machine_of(tokens, &line));
    let reply = match machine {
        Some(machine) => json!({"ok": true, "machine": machine}),
        None => json!({"error": UNAUTHORIZED, "code": "unauthorized"}),
    };
    send(Reply::Line(reply), write).await?;
    Ok(machine)
}

async fn connection(
    q: WriterQueue,
    stream: TcpStream,
    access: Arc<Access>,
    mut stop: watch::Receiver<()>,
) {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut machine = None;
    if let Some(tokens) = access.tokens() {
        let greeted = tokio::select! {
            biased;
            _ = stop.changed() => return,
            greeted = greet(tokens, &mut reader, &mut write) => greeted,
        };
        match greeted {
            Ok(Some(named)) => machine = Some(named),
            Ok(None) => return close(reader, write, stop).await,
            Err(_) => return,
        }
    }
    loop {
        let line = tokio::select! {
            biased;
            _ = stop.changed() => return,
            line = read_line(&mut reader) => line,
        };
        let Ok(line) = line else { return };
        let (reply, last) = match line {
            Line::Closed => return,
            Line::TooLong => {
                let error = format!("line too long (limit {MAX_LINE_BYTES} bytes)");
                (Reply::Line(json!({"error": error})), false)
            }
            Line::NotUtf8(e) => {
                let error = format!("bad request: request line is not UTF-8: {e}");
                (Reply::Line(json!({"error": error})), true)
            }
            Line::Text(text) => answer(&q, &text, machine).await,
        };
        let reply = match reply {
            Reply::Authenticate if access.tokens().is_some() => {
                let error = "bad request: this connection has already authenticated";
                Reply::Line(json!({"error": error}))
            }
            reply => reply,
        };
        if send(reply, &mut write).await.is_err() {
            return;
        }
        if last {
            return close(reader, write, stop).await;
        }
    }
}

/// The next connection, with Nagle's algorithm off: it would hold back the small end
/// of a reply that goes out in several writes (ADR 0089). A failure to turn it off
/// only makes that connection slower, so it is served all the same.
async fn accept(listener: &TcpListener) -> std::io::Result<(TcpStream, SocketAddr)> {
    let (stream, peer) = listener.accept().await?;
    if let Err(e) = stream.set_nodelay(true) {
        log(format_args!("set_nodelay failed: {e}"));
    }
    Ok((stream, peer))
}

/// Prints to stderr. A failed write must not end the server (ADR 0032).
fn log(message: impl Display) {
    let _ = writeln!(std::io::stderr(), "harbormaster: {message}");
}

/// How long `serve` waits for the last replies once the writer task has stopped.
const LAST_REPLIES: Duration = Duration::from_secs(5);

/// Newline-delimited JSON over TCP, bound to loopback only.
pub struct Server {
    listener: TcpListener,
    addr: SocketAddr,
    queue: WriterQueue,
    access: Access,
}

impl Server {
    /// Binds `addr`, which must be a loopback address (for example `127.0.0.1:0`).
    pub async fn bind(addr: &str, queue: WriterQueue) -> Result<Self, Error> {
        Self::bind_with(addr, queue, Access::default()).await
    }

    /// Binds `addr` and serves only the peers `access` permits.
    ///
    /// A loopback address works as with [`Server::bind`]. A private
    /// non-loopback address (for example the address of a mesh VPN
    /// interface) is accepted only with a non-empty allowlist and a list of
    /// tokens ([`Access::with_tokens`]). Wildcard and public addresses are
    /// always refused. The address is checked before anything is bound.
    pub async fn bind_with(addr: &str, queue: WriterQueue, access: Access) -> Result<Self, Error> {
        let resolved: Vec<SocketAddr> = tokio::net::lookup_host(addr)
            .await
            .map_err(|e| Error::Config(format!("cannot resolve {addr}: {e}")))?
            .collect();
        if resolved.is_empty() {
            return Err(Error::Config(format!("{addr} resolves to no address")));
        }
        for a in &resolved {
            let ip = a.ip();
            if ip.is_loopback() {
                continue;
            }
            if ip.is_unspecified() || !crate::access::is_private(ip) {
                return Err(Error::Config(format!(
                    "{a} is not a loopback or private address"
                )));
            }
            if access.is_open() {
                return Err(Error::Config(format!(
                    "{a} is not loopback: name the peers allowed to connect"
                )));
            }
            if access.tokens().is_none() {
                return Err(Error::Config(format!(
                    "{a} is not loopback: list the tokens of the machines (HARBORMASTER_TOKENS)"
                )));
            }
        }
        let listener = TcpListener::bind(resolved.as_slice())
            .await
            .map_err(|e| Error::Backend(e.to_string()))?;
        let bound = listener
            .local_addr()
            .map_err(|e| Error::Backend(e.to_string()))?;
        Ok(Self {
            listener,
            addr: bound,
            queue,
            access,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Accepts connections until the writer task stops, then returns so the
    /// caller can exit and be restarted: a server that cannot write is down.
    /// Before it returns, the listener closes and each connection answers the
    /// request it is handling, for at most 5 seconds in all.
    ///
    /// Dropping the returned future stops the server: the listener closes, and
    /// each connection answers the request it is handling, then closes.
    pub async fn serve(self) {
        let Self {
            listener,
            queue,
            access,
            ..
        } = self;
        let access = Arc::new(access);
        let (stop, stopping) = watch::channel(());
        loop {
            tokio::select! {
                () = queue.stopped() => break,
                accepted = accept(&listener) => match accepted {
                    Ok((stream, peer)) => {
                        if access.permits(peer.ip()) {
                            let (q, access) = (queue.clone(), Arc::clone(&access));
                            tokio::spawn(connection(q, stream, access, stopping.clone()));
                        }
                    }
                    Err(e) => {
                        log(format_args!("accept failed: {e}"));
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
            }
        }
        log("the writer task stopped, shutting down");
        drop((listener, stopping));
        stop.send_replace(());
        if tokio::time::timeout(LAST_REPLIES, stop.closed())
            .await
            .is_err()
        {
            log(format_args!(
                "connections still open after {LAST_REPLIES:?}, stopping anyway"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crewlog::{Store, connect};
    use tokio::time::timeout;

    use super::*;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll};

    async fn queue() -> WriterQueue {
        let db = connect("turso://:memory:").await.unwrap();
        db.migrate().await.unwrap();
        WriterQueue::new(Arc::new(db))
    }

    /// A reply goes out in several writes, and Nagle's algorithm would hold a small one
    /// back until the client has acknowledged the one before.
    #[tokio::test]
    async fn an_accepted_stream_does_not_delay_small_writes() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (accepted, client) = tokio::join!(accept(&listener), TcpStream::connect(addr));
        let _client = client.unwrap();
        assert!(accepted.unwrap().0.nodelay().unwrap());
    }

    #[tokio::test]
    async fn serve_returns_when_the_writer_task_dies() {
        let q = queue().await;
        let server = Server::bind("127.0.0.1:0", q.clone()).await.unwrap();
        let serving = tokio::spawn(server.serve());
        q.crash().await;
        timeout(Duration::from_secs(10), serving)
            .await
            .expect("serve must stop once nothing can be written")
            .unwrap();
        assert!(q.insert_task("t", "after", 0).await.is_err());
    }

    /// The server has a runtime with one thread, so nothing more is written once
    /// `serve` has returned, as in a program that then exits. There are more clients
    /// than the 61 tasks that tokio runs before it looks at `serve` again.
    #[test]
    fn every_waiting_client_has_its_reply_when_serve_returns() {
        use std::io::{BufRead, BufReader, Write};

        const CLIENTS: usize = 100;
        let (started, start) = std::sync::mpsc::channel();
        let serving = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let q = queue().await;
                let server = Server::bind("127.0.0.1:0", q.clone()).await.unwrap();
                let (crash, when) = tokio::sync::oneshot::channel();
                q.crash_when(when).await;
                started.send((server.local_addr(), q, crash)).unwrap();
                server.serve().await;
            });
        });
        let (addr, q, crash) = start.recv().unwrap();
        let clients: Vec<_> = (0..CLIENTS)
            .map(|i| {
                let mut client = std::net::TcpStream::connect(addr).unwrap();
                let request = json!({"op":"insert_task","id":format!("t{i}"),"title":"x"});
                client.write_all(format!("{request}\n").as_bytes()).unwrap();
                client
            })
            .collect();
        let since = std::time::Instant::now();
        while q.waiting() < CLIENTS {
            assert!(since.elapsed() < Duration::from_secs(60), "{}", q.waiting());
            std::thread::sleep(Duration::from_millis(5));
        }

        let crashed = std::time::Instant::now();
        crash.send(()).unwrap();

        serving.join().unwrap();
        assert!(crashed.elapsed() < LAST_REPLIES, "idle clients held it");
        let unanswered = clients
            .into_iter()
            .filter(|client| {
                let mut reply = String::new();
                let read = BufReader::new(client).read_line(&mut reply);
                read.is_err() || !reply.contains("the writer queue has stopped")
            })
            .count();
        assert_eq!(unanswered, 0, "of {CLIENTS} clients");
    }

    /// A write that went straight to the store would still be done after the writer task died.
    #[tokio::test]
    async fn every_write_goes_through_the_writer_task() {
        let q = queue().await;
        for id in ["open", "held", "over"] {
            q.insert_task(id, "x", 0).await.unwrap();
        }
        for (id, at) in [("held", now()), ("over", 0)] {
            assert!(q.claim_task_leased(id, "ann", 0, at, 900).await.unwrap());
        }
        let mut waits = NewTask::new("waits", "x", "ann");
        waits.blocked_by = vec!["open".into()];
        assert!(q.create_task(&waits, 0).await.unwrap().created);
        let before = q.store().snapshot().await.unwrap();
        q.crash().await;

        let note = r#""id":"n","ts":1,"author":"ann","kind":"k","body":"b""#;
        let held = r#""id":"held","owner":"ann","version":1"#;
        for write in [
            format!(r#"{{"op":"insert_note",{note}}}"#),
            format!(
                r#"{{"op":"insert_note_fenced",{note},"task":"held","owner":"ann","version":1}}"#
            ),
            format!(r#"{{"op":"insert_note_on_task",{note},"task":"open"}}"#),
            r#"{"op":"insert_task","id":"new","title":"x"}"#.into(),
            r#"{"op":"create_task","id":"new","title":"x","created_by":"ann"}"#.into(),
            r#"{"op":"create_task","id":"new","title":"x","created_by":"ann","blocked_by":["open"]}"#
                .into(),
            r#"{"op":"remove_blocker","id":"waits","blocker":"open"}"#.into(),
            r#"{"op":"claim_task","id":"open","owner":"bob","expected_version":0}"#.into(),
            format!(r#"{{"op":"renew_lease",{held},"ttl":1000}}"#),
            r#"{"op":"reclaim_expired","id":"over","owner":"bob","version":1,"ttl":9}"#.into(),
            format!(r#"{{"op":"finish_task",{held},"outcome":"done"}}"#),
            format!(r#"{{"op":"release_task",{held}}}"#),
            r#"{"op":"assign_task","id":"open","assignee":"pc","expected_version":0}"#.into(),
            r#"{"op":"set_repo_limit","repo":"web","limit":1}"#.into(),
            r#"{"op":"cancel_task","id":"open","expected_version":0}"#.into(),
            r#"{"op":"reopen_task","id":"open","expected_version":0}"#.into(),
        ] {
            let (Reply::Line(reply), _) = answer(&q, &write, None).await else {
                panic!("{write}: a backup");
            };
            let stopped = json!({"error": "storage error: the writer queue has stopped"});
            assert_eq!(reply, stopped, "{write}");
        }
        assert_eq!(q.store().snapshot().await.unwrap(), before);
    }

    /// A sink that keeps what is written, for checking the bytes of a list.
    #[derive(Default)]
    struct VecWriter {
        bytes: Vec<u8>,
        /// How many rows had been made at each write.
        made: Vec<usize>,
    }

    impl AsyncWrite for VecWriter {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            self.made.push(MADE.load(Ordering::SeqCst));
            self.bytes.extend_from_slice(buf);
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    static MADE: AtomicUsize = AtomicUsize::new(0);

    fn counted_row(row: &usize) -> Value {
        MADE.fetch_add(1, Ordering::SeqCst);
        json!({"n": row, "pad": "x".repeat(1000)})
    }

    /// `write_list` of `rows`, and how many turns it took.
    async fn turns(rows: &[Note]) -> (String, usize) {
        let mut out = VecWriter::default();
        let mut turns = 0;
        {
            let mut writing = std::pin::pin!(write_list(&mut out, "notes", rows, note_json));
            std::future::poll_fn(|cx| {
                turns += 1;
                writing.as_mut().poll(cx)
            })
            .await
            .unwrap();
        }
        (String::from_utf8(out.bytes).unwrap(), turns)
    }

    #[tokio::test]
    async fn a_long_list_is_written_in_several_turns() {
        let notes = |bytes: usize| -> Vec<Note> {
            let note = |i: usize| Note::new(format!("n{i}"), 0, "a", "k", "b".repeat(bytes));
            (0..8).map(note).collect()
        };
        for (rows, expected) in [
            (vec![], 1),
            (notes(100), 1),
            (notes(TURN), 8),
            (notes(3 * TURN), 32),
        ] {
            let whole = json!({"notes": rows.iter().map(note_json).collect::<Vec<_>>()});
            let (line, turns) = turns(&rows).await;
            assert!(line == format!("{whole}\n"), "{} rows", rows.len());
            assert_eq!(turns, expected);
        }
    }

    /// A list is written as it is made, not only once every row is in memory.
    #[tokio::test]
    async fn a_list_is_written_before_all_its_rows_are_made() {
        MADE.store(0, Ordering::SeqCst);
        let rows: Vec<usize> = (0..200).collect();
        let mut out = VecWriter::default();
        write_list(&mut out, "rows", &rows, counted_row)
            .await
            .unwrap();
        let first = out.made.first().copied().unwrap();
        assert!(
            first < rows.len(),
            "the first write came after all {first} rows were made"
        );
        assert!(out.made.len() > 1, "the list was written in one piece");
        let whole = json!({"rows": rows.iter().map(counted_row).collect::<Vec<_>>()});
        assert_eq!(String::from_utf8(out.bytes).unwrap(), format!("{whole}\n"));
    }

    /// The task is made by then, so the caller must not get an error.
    #[tokio::test]
    async fn a_new_task_has_no_hint_if_the_list_of_repos_cannot_be_read() {
        async fn create(q: &WriterQueue, id: &str) -> Value {
            let task = json!({"op":"create_task","id":id,"title":"x","created_by":"ann","repo":id});
            let (Reply::Line(reply), _) = answer(q, &task.to_string(), None).await else {
                panic!("a backup");
            };
            reply
        }
        let q = queue().await;
        q.set_repo_limit("web", Some(1)).await.unwrap();
        let hinted = create(&q, "Web").await;
        assert!(hinted["hint"].is_string(), "{hinted}");

        let no_tables = connect("turso://:memory:").await.unwrap();
        assert!(no_tables.list_repos(0).await.is_err());
        let blind = q.clone().reading(no_tables);
        assert_eq!(create(&blind, "wEb").await, json!({"created": true}));
        assert!(q.store().get_task("wEb").await.unwrap().is_some());
    }

    #[tokio::test]
    async fn serve_keeps_running_while_the_writer_lives() {
        let q = queue().await;
        let server = Server::bind("127.0.0.1:0", q.clone()).await.unwrap();
        let serving = tokio::spawn(server.serve());
        q.insert_task("t", "ok", 0).await.unwrap();
        assert!(timeout(Duration::from_millis(300), serving).await.is_err());
    }
}
