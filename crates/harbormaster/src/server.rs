use std::net::SocketAddr;
use std::time::Duration;

use crewlog::{DEFAULT_LEASE_SECS, Error, NewTask, Note, Store, Task};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::{Access, WriterQueue};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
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
}

/// Refuses a field it does not know, as every newer request does (ADR 0076). So a sender
/// that adds `owner` and `version` gets an error, not a note without the check.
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
}

impl From<CreateTask> for NewTask {
    fn from(t: CreateTask) -> Self {
        let mut new = NewTask::new(t.id, t.title, t.created_by);
        new.brief = t.brief;
        new.repo = t.repo;
        new.assignee = t.assignee;
        new
    }
}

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
    json!({"id": t.id, "title": t.title, "state": t.state, "owner": t.owner,
        "version": t.version, "lease_until": t.lease_until, "repo": t.repo,
        "assignee": t.assignee, "created_by": t.created_by,
        "created_at": t.created_at, "updated_at": t.updated_at})
}

fn task_json(t: &Task) -> Value {
    let mut task = listed_json(t);
    task["brief"] = json!(t.brief);
    task
}

fn error_json(e: &Error) -> Value {
    let mut reply = json!({"error": e.to_string()});
    if let Error::Refused { code, .. } = e {
        reply["code"] = code.as_str().into();
    }
    reply
}

async fn handle(q: &WriterQueue, req: Request) -> Result<Value, Error> {
    Ok(match req {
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
            let notes = q.store().list_notes(&task).await?;
            json!({"notes": notes.iter().map(note_json).collect::<Vec<_>>()})
        }
        Request::GetNote { id } => {
            json!({"note": q.store().get_note(&id).await?.as_ref().map(note_json)})
        }
        Request::CountNotes => json!({"count": q.store().count_notes().await?}),
        Request::SearchNotes { keyword } => {
            let notes = q.store().search_notes(&keyword).await?;
            json!({"notes": notes.iter().map(note_json).collect::<Vec<_>>()})
        }
        Request::SearchNotesPattern { pattern } => {
            let notes = q.store().search_notes_pattern(&pattern).await?;
            json!({"notes": notes.iter().map(note_json).collect::<Vec<_>>()})
        }
        Request::InsertTask { id, title } => {
            q.insert_task(&id, &title, now()).await?;
            json!({"ok": true})
        }
        Request::CreateTask(task) => {
            json!({"created": q.create_task(&task.into(), now()).await?.created})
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
            let tasks = q.store().list_tasks(state.as_deref()).await?;
            json!({"tasks": tasks.iter().map(listed_json).collect::<Vec<_>>()})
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
    })
}

/// The reply to `line`, and whether to close the connection after it: a line
/// that is neither empty nor JSON means the peer speaks another protocol.
async fn answer(q: &WriterQueue, line: &str) -> (Value, bool) {
    match serde_json::from_str::<Request>(line) {
        Ok(req) => {
            let reply = handle(q, req).await;
            (reply.unwrap_or_else(|e| error_json(&e)), false)
        }
        Err(e) => {
            let close = !line.is_empty() && serde_json::from_str::<IgnoredAny>(line).is_err();
            (json!({"error": format!("bad request: {e}")}), close)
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
    Line::Text(String::from_utf8_lossy(&line).into_owned())
}

async fn connection(q: WriterQueue, stream: TcpStream, mut stop: watch::Receiver<()>) {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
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
                (json!({"error": error}), false)
            }
            Line::Text(text) => answer(&q, &text).await,
        };
        let mut reply = reply.to_string();
        reply.push('\n');
        if write.write_all(reply.as_bytes()).await.is_err() {
            return;
        }
        if last {
            return close(reader, write, stop).await;
        }
    }
}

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
    /// interface) is accepted only with a non-empty allowlist. Wildcard and
    /// public addresses are always refused. The address is checked before
    /// anything is bound.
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
    ///
    /// Dropping the returned future stops the server: the listener closes, and
    /// each connection answers the request it is handling, then closes.
    pub async fn serve(self) {
        let (_stop, stopping) = watch::channel(());
        loop {
            tokio::select! {
                () = self.queue.stopped() => {
                    eprintln!("harbormaster: the writer task stopped, shutting down");
                    return;
                }
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, peer)) => {
                        if self.access.permits(peer.ip()) {
                            let queue = self.queue.clone();
                            tokio::spawn(connection(queue, stream, stopping.clone()));
                        }
                    }
                    Err(e) => {
                        eprintln!("harbormaster: accept failed: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crewlog::{Store, connect};
    use tokio::time::timeout;

    use super::*;

    async fn queue() -> WriterQueue {
        let db = connect("turso://:memory:").await.unwrap();
        db.migrate().await.unwrap();
        WriterQueue::new(Arc::new(db))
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

    #[tokio::test]
    async fn serve_keeps_running_while_the_writer_lives() {
        let q = queue().await;
        let server = Server::bind("127.0.0.1:0", q.clone()).await.unwrap();
        let serving = tokio::spawn(server.serve());
        q.insert_task("t", "ok", 0).await.unwrap();
        assert!(timeout(Duration::from_millis(300), serving).await.is_err());
    }
}
