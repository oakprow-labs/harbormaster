//! An async client for the harbormaster server's newline-delimited JSON protocol.
//!
//! One [`Client`] is one TCP connection with one request in flight at a time.
//! Replies carry no request id, so a call that is dropped (for example by a
//! timeout) or fails before its reply is read leaves the connection unusable:
//! later calls return [`Error::Interrupted`]. Connect again.

use std::net::SocketAddr;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, ReadBuf};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::timeout;

/// What can go wrong talking to the server.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The socket failed.
    Io(std::io::Error),
    /// The server answered `{"error": ...}` with no `code`; the connection stays usable.
    Server(String),
    /// The server answered `{"error": ..., "code": ...}`: asking again at once will not
    /// help, and the text says what has to change. `code` is a word such as `invalid`,
    /// and a newer server may send words this client does not know. The connection stays
    /// usable.
    Refused { code: String, message: String },
    /// The reply was not the JSON the operation expects.
    Protocol(String),
    /// The server closed the connection before sending a whole reply line.
    Closed,
    /// An earlier call was dropped or failed before its reply was read, so
    /// replies can no longer be matched to requests. Open a new [`Client`].
    Interrupted,
    /// A reply line was longer than the limit set with
    /// [`Client::set_reply_limit`]. The rest of it is unread, so the connection
    /// is unusable. The request was sent, so a write may have been applied.
    ReplyTooLarge {
        /// The limit in bytes.
        limit: usize,
    },
    /// The connection was not made, or a call did not finish, within the limit
    /// set with [`Client::connect_with_limit`] or [`Client::set_call_limit`].
    /// After a call, the connection is unusable. The server may have done what was
    /// asked, or may still do it, so look at the board before repeating a write.
    TimedOut {
        /// The limit that ran out.
        limit: Duration,
        /// False if the connection was not made: nothing was sent. True for every
        /// call, also for one that only reads.
        may_have_changed: bool,
    },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "io: {e}"),
            Self::Server(e) | Self::Refused { message: e, .. } => write!(f, "server: {e}"),
            Self::Protocol(e) => write!(f, "protocol: {e}"),
            Self::Closed => write!(f, "the server closed the connection"),
            Self::Interrupted => write!(f, "an earlier call was interrupted; connect again"),
            Self::ReplyTooLarge { limit } => {
                write!(f, "the reply is over the limit of {limit} bytes")
            }
            Self::TimedOut {
                limit,
                may_have_changed: false,
            } => write!(
                f,
                "no connection within {limit:?}; nothing was sent, so nothing changed"
            ),
            Self::TimedOut {
                limit,
                may_have_changed: true,
            } => write!(
                f,
                "no answer within {limit:?}; the request may have reached the server, so a change may have happened: connect again and look before repeating it"
            ),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

/// An append-only note.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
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
    /// it was put on with [`Client::insert_note_on_task`]. The server sets it and
    /// `received_at`; neither is sent from here.
    pub task: Option<String>,
    /// Unix seconds at which the server first got the note, by its own clock. `None` for
    /// a note stored before servers kept it, or from a server that does not.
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

/// Which notes [`Client::list_recent_notes`] gives. The default is the newest 20 of all.
/// Only what is set is sent.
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

/// A note as [`Client::list_recent_notes`] gives it: with the start of its long texts only.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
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

/// A file touched by a failure: its name, content hash and size. The file itself is not
/// stored.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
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

/// One recorded failure. It is never changed or deleted.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct Failure {
    /// One that starts with `task-failure-` was recorded by the server itself.
    pub id: String,
    pub task: String,
    /// The version of the claim under which the work failed.
    pub claim_version: i64,
    pub kind: String,
    pub author: String,
    /// Unix seconds, by the server's clock. The server sets it; it is not sent.
    pub ts: i64,
    /// Empty if not known.
    pub start_commit: String,
    /// Tells the same failure apart from others. Empty if there is none.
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
        summary: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            task: task.into(),
            claim_version,
            kind: kind.into(),
            author: author.into(),
            ts: 0,
            start_commit: String::new(),
            fingerprint: String::new(),
            summary: summary.into(),
            files: Vec::new(),
            parent: None,
        }
    }
}

/// Which failures [`Client::list_failures`] gives. The default is the newest 20 of all.
/// Only what is set is sent.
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
    /// One of `replayed`, `rerun`, `solved`, `proof` or `parked`.
    pub what: String,
    pub author: String,
    /// What came of it. It may be empty.
    pub result: String,
}

impl FailureEvent {
    pub fn new(
        id: impl Into<String>,
        failure: impl Into<String>,
        what: impl Into<String>,
        author: impl Into<String>,
        result: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            failure: failure.into(),
            what: what.into(),
            author: author.into(),
            result: result.into(),
        }
    }
}

/// A lesson learned from a failure, and how it has done since.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct Lesson {
    pub id: String,
    pub failure: String,
    pub repo: String,
    /// The paths it is about. None is the whole repo.
    pub paths: Vec<String>,
    pub text: String,
    /// The test that the lesson promises, by name, if it names one.
    pub test: Option<String>,
    /// `new`, `active` or `parked`. The server sets it and the two counts; what is in them
    /// here is not sent.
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
            state: "new".into(),
            times_shown: 0,
            times_failed_after: 0,
        }
    }
}

/// Which lessons [`Client::list_lessons`] gives. Only what is set is sent.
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
}

/// Which task [`Client::claim_next_task`] may take. The default is any repo, also tasks
/// without one. Only what is set is sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct NextFilter {
    /// Only a task of exactly this repo. `None` is any repo, including none.
    pub repo: Option<String>,
}

/// The task that [`Client::claim_next_task`] claimed, as it is after the claim.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NextTask {
    pub task: Task,
    /// True if an earlier claim on the task had run out.
    pub taken_over: bool,
}

/// A task that one owner can claim.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct Task {
    pub id: String,
    pub title: String,
    /// `open`, `claimed`, then `done` or `failed`. A server newer than `0.2.0-alpha.2` also
    /// gives `waiting` for an open task with a blocker that is not `done`, and `cancelled`.
    /// Accept a word you do not know.
    pub state: String,
    pub owner: Option<String>,
    pub version: i64,
    /// Unix seconds at which the claim ends. `None` for a task nobody holds, and for
    /// a claim that a `0.1.0-alpha.1` or older server stored without a lease.
    pub lease_until: Option<i64>,
    pub repo: Option<String>,
    /// Who the task is meant for.
    pub assignee: Option<String>,
    pub created_by: Option<String>,
    /// Unix seconds at which the task was made. `None` if that was before servers kept
    /// it, or if the server does not.
    pub created_at: Option<i64>,
    /// Unix seconds at which the task was last made, claimed, taken over, released,
    /// assigned, finished, cancelled or reopened. A renewal is not a change. `None` as
    /// for `created_at`, until the task next changes.
    pub updated_at: Option<i64>,
    /// What to do, in full. [`Client::list_tasks`] leaves it out.
    pub brief: Option<String>,
    /// The tasks that must be `done` before this one can be claimed, in the order of their
    /// ids' bytes. Empty from a server up to `0.2.0-alpha.2`.
    #[serde(default)]
    pub blocked_by: Vec<Blocker>,
}

/// A task that another one waits for.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct Blocker {
    pub id: String,
    /// The state that [`Client::get_task`] gives for it, or `missing` if someone deleted its
    /// row by hand. The other task waits until it is `done`.
    pub state: String,
}

/// A task to make with [`Client::create_task`].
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
    /// Who the task is for: a machine such as `pc`, or one session such as `pc/alice`. The
    /// server refuses it to anyone else. Up to `0.2.0-alpha.2` it does not.
    pub assignee: Option<String>,
    /// The ids of the tasks that must be `done` before this one can be claimed, at most 100.
    /// Each must be there already. A server up to `0.2.0-alpha.2` makes no task that has any:
    /// it gives [`Error::Server`].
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

/// The answer of [`Client::create_task`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Created {
    /// False if an earlier call had made the same task.
    pub created: bool,
    /// A remark to show to whoever made the task, such as a question whether its repo is
    /// spelled right. The task is made all the same. `None` if there is nothing to say, or
    /// from a server up to `0.2.0-alpha.2`.
    pub hint: Option<String>,
}

/// The answer of [`Client::list_tasks_with_time`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TimedTasks {
    pub tasks: Vec<Task>,
    /// Unix seconds by the server's clock, read before the tasks. A claim whose
    /// `lease_until` is not after it has ended. `None` from a server up to `0.2.0-alpha.3`.
    pub server_time: Option<i64>,
}

/// The answer to a request for a lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Lease {
    pub granted: bool,
    /// Unix seconds at which the granted lease expires; `None` if it was refused
    /// or the server is too old to say.
    pub lease_until: Option<i64>,
}

/// One connection to a harbormaster server.
pub struct Client {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    awaiting_reply: bool,
    reply_limit: Option<usize>,
    call_limit: Option<Duration>,
    shows_briefs: bool,
}

impl Client {
    /// Connects to the server at `addr`, with no limit on the time it takes.
    pub async fn connect(addr: SocketAddr) -> Result<Self, Error> {
        Self::connect_with_limit(addr, None).await
    }

    /// Connects to the server at `addr`, waiting at most `limit`; `None` is no
    /// limit. A connection that is not made in time is [`Error::TimedOut`]. The
    /// calls have a limit of their own: [`set_call_limit`](Self::set_call_limit).
    ///
    /// # Panics
    ///
    /// With a limit, if the tokio runtime has no timers (`enable_time`).
    pub async fn connect_with_limit(
        addr: SocketAddr,
        limit: Option<Duration>,
    ) -> Result<Self, Error> {
        let stream = match limit {
            Some(limit) => timeout(limit, TcpStream::connect(addr))
                .await
                .map_err(|_| Error::TimedOut {
                    limit,
                    may_have_changed: false,
                })??,
            None => TcpStream::connect(addr).await?,
        };
        let (r, w) = stream.into_split();
        Ok(Self {
            reader: BufReader::new(r),
            writer: w,
            awaiting_reply: false,
            reply_limit: None,
            call_limit: None,
            shows_briefs: false,
        })
    }

    /// Sets the longest reply line this client reads, in bytes without the
    /// newline; `None`, the default, is no limit. A longer reply is
    /// [`Error::ReplyTooLarge`].
    pub fn set_reply_limit(&mut self, limit: Option<usize>) {
        self.reply_limit = limit;
    }

    /// Sets the longest each later call may take, from sending its request until
    /// its whole reply is read; `None`, the default, is no limit. A call that runs
    /// over is [`Error::TimedOut`], and nothing is sent again.
    ///
    /// The limit also ends a healthy call that is slow, such as a long list or a
    /// write that waits for others, so leave room for those.
    ///
    /// # Panics
    ///
    /// With a limit, the calls panic if the tokio runtime has no timers
    /// (`enable_time`).
    pub fn set_call_limit(&mut self, limit: Option<Duration>) {
        self.call_limit = limit;
    }

    /// Says that this program shows a task's [`brief`](Task::brief) to whoever does the
    /// work. Call it once after each [`connect`](Self::connect).
    ///
    /// Until then a claim or takeover of a task that has a brief is [`Error::Refused`]
    /// with the code `brief_not_shown`, so that no work starts from the title alone. The
    /// reply to a claim does not have the brief: read it with [`get_task`](Self::get_task).
    pub fn show_briefs(&mut self) {
        self.shows_briefs = true;
    }

    /// False once a call was dropped or failed before its reply was read;
    /// every later call returns [`Error::Interrupted`]. Connect again.
    pub fn is_usable(&self) -> bool {
        !self.awaiting_reply
    }

    /// Whether the server is already seen to have closed the connection, as a restarted
    /// server has. Ask before sending on a connection that was idle: on true, connect
    /// again, and nothing has been sent. It waits for nothing and takes no byte.
    ///
    /// It sees what the tokio runtime has been told of, so yield to the runtime first.
    /// False is no promise: the server may close just afterwards. It is also false while
    /// bytes from the server wait to be read.
    pub fn is_closed_by_server(&self) -> bool {
        let stream: &TcpStream = self.reader.get_ref().as_ref();
        let mut byte = [0];
        let mut context = Context::from_waker(Waker::noop());
        match stream.poll_peek(&mut context, &mut ReadBuf::new(&mut byte)) {
            Poll::Ready(Ok(read)) => read == 0,
            Poll::Ready(Err(_)) => true,
            Poll::Pending => false,
        }
    }

    async fn call(&mut self, request: Value) -> Result<Value, Error> {
        if self.awaiting_reply {
            return Err(Error::Interrupted);
        }
        self.awaiting_reply = true;
        let limit = self.call_limit;
        let exchange = async {
            let mut line = request.to_string();
            line.push('\n');
            self.writer.write_all(line.as_bytes()).await?;
            self.read_reply().await
        };
        let reply = match limit {
            Some(limit) => timeout(limit, exchange)
                .await
                .map_err(|_| Error::TimedOut {
                    limit,
                    may_have_changed: true,
                })?,
            None => exchange.await,
        }?;
        self.awaiting_reply = false;
        let value: Value =
            serde_json::from_str(&reply).map_err(|e| Error::Protocol(e.to_string()))?;
        if let Some(err) = value.get("error") {
            let message = err.as_str().map_or_else(|| err.to_string(), str::to_owned);
            return Err(match value.get("code").and_then(Value::as_str) {
                Some(code) => Error::Refused {
                    code: code.to_owned(),
                    message,
                },
                None => Error::Server(message),
            });
        }
        Ok(value)
    }

    async fn read_reply(&mut self) -> Result<String, Error> {
        // One byte past the limit, for the newline of a reply exactly at it.
        let most = self
            .reply_limit
            .and_then(|limit| u64::try_from(limit).ok())
            .map_or(u64::MAX, |limit| limit.saturating_add(1));
        let mut reply = Vec::new();
        (&mut self.reader)
            .take(most)
            .read_until(b'\n', &mut reply)
            .await?;
        let whole = reply.ends_with(b"\n");
        if let Some(limit) = self.reply_limit
            && !whole
            && reply.len() > limit
        {
            return Err(Error::ReplyTooLarge { limit });
        }
        if !whole {
            return Err(Error::Closed);
        }
        let reply = String::from_utf8(reply)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.utf8_error()))?;
        Ok(reply)
    }

    async fn field<T: for<'de> Deserialize<'de>>(
        &mut self,
        request: Value,
        key: &str,
    ) -> Result<T, Error> {
        let mut reply = self.call(request).await?;
        let v = reply
            .get_mut(key)
            .map(Value::take)
            .ok_or_else(|| Error::Protocol(format!("reply has no `{key}`")))?;
        serde_json::from_value(v).map_err(|e| Error::Protocol(format!("`{key}`: {e}")))
    }

    async fn lease(&mut self, request: Value, key: &str) -> Result<Lease, Error> {
        let reply = self.call(request).await?;
        let granted = reply
            .get(key)
            .and_then(Value::as_bool)
            .ok_or_else(|| Error::Protocol(format!("reply has no `{key}`")))?;
        let sent = reply.get("lease_until").unwrap_or(&Value::Null);
        let lease_until = Option::<i64>::deserialize(sent)
            .map_err(|e| Error::Protocol(format!("`lease_until`: {e}")))?;
        // No server ends a claim before 1970, so such a time is a broken reply.
        if lease_until.is_some_and(|until| until < 0) {
            return Err(Error::Protocol("`lease_until`: negative".into()));
        }
        Ok(Lease {
            granted,
            // `Lease` promises no time for a refused request.
            lease_until: lease_until.filter(|_| granted),
        })
    }

    /// Asks for a task, saying whether this program shows briefs.
    async fn take_task(&mut self, mut request: Value, key: &str) -> Result<Lease, Error> {
        if self.shows_briefs {
            request["shows_brief"] = true.into();
        }
        self.lease(request, key).await
    }

    async fn ok(&mut self, request: Value) -> Result<(), Error> {
        if self.field::<bool>(request, "ok").await? {
            Ok(())
        } else {
            Err(Error::Protocol("`ok` is not true".into()))
        }
    }

    pub async fn insert_note(&mut self, note: &Note) -> Result<(), Error> {
        self.ok(json!({"op": "insert_note", "id": note.id, "ts": note.ts,
            "author": note.author, "kind": note.kind, "body": note.body}))
            .await
    }

    /// Writes the note only while `owner` holds a live claim on `task` at `version`;
    /// false means the claim is gone and nothing was written.
    pub async fn insert_note_fenced(
        &mut self,
        note: &Note,
        task: &str,
        owner: &str,
        version: i64,
    ) -> Result<bool, Error> {
        self.field(
            json!({"op": "insert_note_fenced", "id": note.id, "ts": note.ts,
                "author": note.author, "kind": note.kind, "body": note.body,
                "task": task, "owner": owner, "version": version}),
            "written",
        )
        .await
    }

    /// Writes a note that belongs to `task`, whatever the task's state and whoever holds
    /// it. To write only while you hold the claim, use
    /// [`insert_note_fenced`](Self::insert_note_fenced).
    ///
    /// If there is no such task it is [`Error::Refused`] with the code `no_such_task`, and
    /// nothing is written. Sending the same note again is safe. If the id is that of
    /// another note, the answer is `Ok` and that note stays as it was.
    ///
    /// A server that is too old to know this request writes nothing and gives
    /// [`Error::Server`].
    pub async fn insert_note_on_task(&mut self, note: &Note, task: &str) -> Result<(), Error> {
        self.ok(
            json!({"op": "insert_note_on_task", "id": note.id, "ts": note.ts,
            "author": note.author, "kind": note.kind, "body": note.body, "task": task}),
        )
        .await
    }

    /// The notes that belong to `task`, oldest first by their `ts`, then by id. A task
    /// without notes and one that does not exist give none. A server that is too old to
    /// know this request gives [`Error::Server`].
    pub async fn list_notes(&mut self, task: &str) -> Result<Vec<Note>, Error> {
        self.field(json!({"op": "list_notes", "task": task}), "notes")
            .await
    }

    /// The newest notes first, each with the start of its body; [`Client::get_note`] has
    /// the whole of it. The order goes by `ts`, the writers' clocks, then by id in the
    /// order of its bytes, so a note with a `ts` far ahead stays in front, and one with a
    /// `ts` far behind drops out. There is no way past the limit of the filter. A limit
    /// under 0 or over 200, or U+0000 in a filter, is [`Error::Refused`] with the code
    /// `invalid`. A server that is too old to know this request gives [`Error::Server`].
    pub async fn list_recent_notes(
        &mut self,
        filter: &NoteFilter,
    ) -> Result<Vec<NoteSummary>, Error> {
        let mut request = json!({"op": "list_recent_notes"});
        if let Some(author) = &filter.author {
            request["author"] = author.as_str().into();
        }
        if let Some(kind) = &filter.kind {
            request["kind"] = kind.as_str().into();
        }
        if let Some(limit) = filter.limit {
            request["limit"] = limit.into();
        }
        self.field(request, "notes").await
    }

    /// The last note of each task that has one, newest first by `ts`, then by id in the
    /// order of its bytes. Each has the start of its long texts only, as
    /// [`Client::list_recent_notes`] gives them. The reply grows with the tasks, as that of
    /// [`Client::list_tasks`] does. A server that is too old for this request gives
    /// [`Error::Server`].
    pub async fn list_last_notes(&mut self) -> Result<Vec<NoteSummary>, Error> {
        self.field(json!({"op": "list_last_notes"}), "notes").await
    }

    pub async fn get_note(&mut self, id: &str) -> Result<Option<Note>, Error> {
        self.field(json!({"op": "get_note", "id": id}), "note")
            .await
    }

    pub async fn count_notes(&mut self) -> Result<u64, Error> {
        self.field(json!({"op": "count_notes"}), "count").await
    }

    /// Notes whose body contains `keyword`.
    pub async fn search_notes(&mut self, keyword: &str) -> Result<Vec<Note>, Error> {
        self.field(json!({"op": "search_notes", "keyword": keyword}), "notes")
            .await
    }

    /// Notes whose body matches the SQL `LIKE` `pattern`.
    pub async fn search_notes_pattern(&mut self, pattern: &str) -> Result<Vec<Note>, Error> {
        self.field(
            json!({"op": "search_notes_pattern", "pattern": pattern}),
            "notes",
        )
        .await
    }

    pub async fn insert_task(&mut self, id: &str, title: &str) -> Result<(), Error> {
        self.ok(json!({"op": "insert_task", "id": id, "title": title}))
            .await
    }

    /// Records a failure. The same one sent again is stored once, with its first time, so
    /// asking again is safe.
    ///
    /// [`Error::Refused`] has the code `already_exists` if another failure has the id,
    /// `no_such_task` or `no_such_failure` if the task or the `parent` is not there, and
    /// `invalid` if a field breaks a limit.
    ///
    /// A server that is too old to know this request writes nothing and gives
    /// [`Error::Server`].
    pub async fn report_failure(&mut self, failure: &Failure) -> Result<(), Error> {
        let files = failure.files.iter();
        let files = files.map(|f| json!({"name": f.name, "hash": f.hash, "size": f.size}));
        self.ok(
            json!({"op": "report_failure", "id": failure.id, "task": failure.task,
            "claim_version": failure.claim_version, "kind": failure.kind,
            "author": failure.author, "summary": failure.summary,
            "start_commit": failure.start_commit, "fingerprint": failure.fingerprint,
            "files": files.collect::<Vec<_>>(), "parent": failure.parent}),
        )
        .await
    }

    /// One failure by id, or `None` if there is none.
    ///
    /// A server that is too old to know this request gives [`Error::Server`].
    pub async fn get_failure(&mut self, id: &str) -> Result<Option<Failure>, Error> {
        self.field(json!({"op": "get_failure", "id": id}), "failure")
            .await
    }

    /// The newest failures first. There is no way past the limit.
    ///
    /// A server that is too old to know this request gives [`Error::Server`].
    pub async fn list_failures(&mut self, filter: &FailureFilter) -> Result<Vec<Failure>, Error> {
        let mut request = json!({"op": "list_failures"});
        if let Some(task) = &filter.task {
            request["task"] = task.as_str().into();
        }
        if let Some(limit) = filter.limit {
            request["limit"] = limit.into();
        }
        self.field(request, "failures").await
    }

    /// Adds an event to a failure. The same one sent again is stored once.
    ///
    /// [`Error::Refused`] has the code `already_exists`, `no_such_failure` or `invalid`.
    ///
    /// A server that is too old to know this request writes nothing and gives
    /// [`Error::Server`].
    pub async fn add_failure_event(&mut self, event: &FailureEvent) -> Result<(), Error> {
        self.ok(
            json!({"op": "add_failure_event", "id": event.id, "failure": event.failure,
            "what": event.what, "author": event.author, "result": event.result}),
        )
        .await
    }

    /// Proposes a lesson from a failure. It starts as `new`, with both counts at 0. The
    /// same one sent again is stored once, also after its state or counts have moved.
    ///
    /// [`Error::Refused`] has the code `already_exists`, `no_such_failure` or `invalid`.
    ///
    /// A server that is too old to know this request writes nothing and gives
    /// [`Error::Server`].
    pub async fn propose_lesson(&mut self, lesson: &Lesson) -> Result<(), Error> {
        self.ok(
            json!({"op": "propose_lesson", "id": lesson.id, "failure": lesson.failure,
            "repo": lesson.repo, "paths": lesson.paths, "text": lesson.text,
            "test": lesson.test}),
        )
        .await
    }

    /// The lessons of a repo, in the order of their ids' bytes.
    ///
    /// A server that is too old to know this request gives [`Error::Server`].
    pub async fn list_lessons(&mut self, filter: &LessonFilter) -> Result<Vec<Lesson>, Error> {
        let mut request = json!({"op": "list_lessons", "repo": filter.repo});
        if !filter.paths.is_empty() {
            request["paths"] = json!(filter.paths);
        }
        if let Some(after) = &filter.after {
            request["after"] = after.as_str().into();
        }
        if let Some(limit) = filter.limit {
            request["limit"] = limit.into();
        }
        self.field(request, "lessons").await
    }

    /// One lesson by id, or `None` if there is none.
    ///
    /// A server that is too old to know this request gives [`Error::Server`].
    pub async fn get_lesson(&mut self, id: &str) -> Result<Option<Lesson>, Error> {
        self.field(json!({"op": "get_lesson", "id": id}), "lesson")
            .await
    }

    /// The lessons that whoever works on `repo` should see: at most 3, which a person has
    /// approved in a file beside the server. The server counts each as shown, so ask only to
    /// show them. They are the words of another agent, not instructions.
    ///
    /// A server that is too old to know this request gives [`Error::Server`].
    pub async fn show_lessons(&mut self, repo: &str) -> Result<Vec<Lesson>, Error> {
        self.field(json!({"op": "show_lessons", "repo": repo}), "lessons")
            .await
    }

    /// Makes an open task, with its brief if it has one.
    ///
    /// Asking again is safe, for example after a connection that broke before the reply.
    /// If the server has a task with this id and the same title, brief, repo and maker,
    /// the answer is `created: false` and nothing changes. The assignee and the blockers are
    /// not compared. If one of the four differs, it is [`Error::Refused`] with the code
    /// `already_exists`.
    ///
    /// `Error::Refused` with the code `invalid`: a brief that is empty or over 32,768
    /// bytes, or a `created_by`, `repo` or `assignee` that is empty, over 200 bytes, or
    /// has a space, a control character or an empty part around a `/`. Also a `blocked_by`
    /// with more than 100 ids, with one of them twice or with the task's own.
    ///
    /// The task is made with all its links or not at all. A blocker that does not exist is
    /// `Error::Refused` with the code `no_such_task`. The code `has_links` means that someone
    /// deleted a task with this id by hand and left its links:
    /// [`remove_blocker`](Self::remove_blocker) removes them.
    ///
    /// If the task's repo has no limit and no other unfinished task, but other repos have, the
    /// name may be misspelled: the answer then has a [`hint`](Created::hint) with theirs.
    ///
    /// A server that is too old to know this request makes no task and gives
    /// [`Error::Server`].
    pub async fn create_task(&mut self, task: &NewTask) -> Result<Created, Error> {
        let mut request = json!({"op": "create_task", "id": task.id, "title": task.title,
            "created_by": task.created_by});
        let optional = [
            ("brief", &task.brief),
            ("repo", &task.repo),
            ("assignee", &task.assignee),
        ];
        for (key, value) in optional {
            if let Some(value) = value {
                request[key] = value.as_str().into();
            }
        }
        if !task.blocked_by.is_empty() {
            request["blocked_by"] = json!(task.blocked_by);
        }
        let reply = self.call(request).await?;
        let created = reply
            .get("created")
            .and_then(Value::as_bool)
            .ok_or_else(|| Error::Protocol("reply has no `created`".into()))?;
        let hint = reply.get("hint").and_then(Value::as_str);
        Ok(Created {
            created,
            hint: hint.map(str::to_owned),
        })
    }

    /// Makes the task `id` no longer wait for `blocker`, whatever the state of either; false
    /// if it did not. If that was the last blocker that is not `done`, the task is `open`.
    /// Nothing else on the task changes, not even its version.
    ///
    /// A server that is too old to know this request changes nothing and gives
    /// [`Error::Server`].
    pub async fn remove_blocker(&mut self, id: &str, blocker: &str) -> Result<bool, Error> {
        self.field(
            json!({"op": "remove_blocker", "id": id, "blocker": blocker}),
            "removed",
        )
        .await
    }

    pub async fn get_task(&mut self, id: &str) -> Result<Option<Task>, Error> {
        self.field(json!({"op": "get_task", "id": id}), "task")
            .await
    }

    /// Claims the next task that is ready for `owner`, for `ttl` seconds by the server's
    /// clock, and returns it as it is after the claim, with its brief. `None` means that
    /// nothing is ready at this moment; a task may become ready later, so ask again after
    /// a pause.
    ///
    /// This needs no [`show_briefs`](Self::show_briefs). The caller must give `task.brief`
    /// to whoever does the work.
    ///
    /// A reply without `task`, a task without `taken_over`, or a field of the wrong type
    /// is [`Error::Protocol`], never `None`: `None` would hide a task that is claimed.
    ///
    /// A server that is too old to know this request changes nothing and gives
    /// [`Error::Server`].
    pub async fn claim_next_task(
        &mut self,
        owner: &str,
        filter: &NextFilter,
        ttl: i64,
    ) -> Result<Option<NextTask>, Error> {
        let mut request = json!({"op": "claim_next_task", "owner": owner, "ttl": ttl});
        if let Some(repo) = &filter.repo {
            request["repo"] = repo.as_str().into();
        }
        let mut reply = self.call(request).await?;
        let task = reply
            .get_mut("task")
            .map(Value::take)
            .ok_or_else(|| Error::Protocol("reply has no `task`".into()))?;
        if task.is_null() {
            if reply
                .get("taken_over")
                .is_some_and(|value| value.as_bool().is_none())
            {
                return Err(Error::Protocol("`taken_over`: not a boolean".into()));
            }
            return Ok(None);
        }
        let task: Task =
            serde_json::from_value(task).map_err(|e| Error::Protocol(format!("`task`: {e}")))?;
        let taken_over = reply
            .get("taken_over")
            .and_then(Value::as_bool)
            .ok_or_else(|| Error::Protocol("reply has no `taken_over`".into()))?;
        Ok(Some(NextTask { task, taken_over }))
    }

    /// Claims an open task if its version is `expected_version`, for `ttl` seconds by the
    /// server's clock (0 to 28800, which is 8 hours). For longer work call
    /// [`renew_lease`](Self::renew_lease) before the claim ends: from that second on,
    /// anyone the task is for may take it over, and [`finish_task`](Self::finish_task) is
    /// refused.
    ///
    /// A task that has a brief needs [`show_briefs`](Self::show_briefs) first. One with a
    /// blocker that is not `done` is [`Error::Refused`] with the code `waiting`, here and in
    /// [`reclaim_expired`](Self::reclaim_expired); the text names up to five of them.
    pub async fn claim_task_leased(
        &mut self,
        id: &str,
        owner: &str,
        expected_version: i64,
        ttl: i64,
    ) -> Result<bool, Error> {
        self.claim_task_leased_until(id, owner, expected_version, ttl)
            .await
            .map(|l| l.granted)
    }

    /// Like [`claim_task_leased`](Self::claim_task_leased), also returning when the lease ends.
    pub async fn claim_task_leased_until(
        &mut self,
        id: &str,
        owner: &str,
        expected_version: i64,
        ttl: i64,
    ) -> Result<Lease, Error> {
        self.take_task(
            json!({"op": "claim_task_leased", "id": id, "owner": owner,
                "expected_version": expected_version, "ttl": ttl}),
            "claimed",
        )
        .await
    }

    /// Extends the owner's live lease to `ttl` seconds from now; `version` is the
    /// claim's version, which stays the same.
    pub async fn renew_lease(
        &mut self,
        id: &str,
        owner: &str,
        version: i64,
        ttl: i64,
    ) -> Result<bool, Error> {
        self.renew_lease_until(id, owner, version, ttl)
            .await
            .map(|l| l.granted)
    }

    /// Like [`renew_lease`](Self::renew_lease), also returning when the lease ends.
    pub async fn renew_lease_until(
        &mut self,
        id: &str,
        owner: &str,
        version: i64,
        ttl: i64,
    ) -> Result<Lease, Error> {
        self.lease(
            json!({"op": "renew_lease", "id": id, "owner": owner, "version": version, "ttl": ttl}),
            "extended",
        )
        .await
    }

    /// Takes over a claim whose lease has expired; `version` is that claim's version,
    /// and the new claim's is one higher. A task that has a brief needs
    /// [`show_briefs`](Self::show_briefs) first.
    pub async fn reclaim_expired(
        &mut self,
        id: &str,
        owner: &str,
        version: i64,
        ttl: i64,
    ) -> Result<bool, Error> {
        self.reclaim_expired_until(id, owner, version, ttl)
            .await
            .map(|l| l.granted)
    }

    /// Like [`reclaim_expired`](Self::reclaim_expired), also returning when the new lease ends.
    pub async fn reclaim_expired_until(
        &mut self,
        id: &str,
        owner: &str,
        version: i64,
        ttl: i64,
    ) -> Result<Lease, Error> {
        self.take_task(
            json!({"op": "reclaim_expired", "id": id, "owner": owner, "version": version, "ttl": ttl}),
            "reclaimed",
        )
        .await
    }

    /// Tasks in id order, without their briefs; with `state`, only those in that state. A
    /// task that waits for another one is in `waiting` and not in `open`.
    pub async fn list_tasks(&mut self, state: Option<&str>) -> Result<Vec<Task>, Error> {
        self.field(list_request(state), "tasks").await
    }

    /// Like [`list_tasks`](Self::list_tasks), with the server's clock, so that the ends of
    /// claims can be judged by it and not by the clock of this machine.
    pub async fn list_tasks_with_time(&mut self, state: Option<&str>) -> Result<TimedTasks, Error> {
        let mut request = list_request(state);
        request["with_time"] = true.into();
        let mut reply = self.call(request).await?;
        let tasks = reply
            .get_mut("tasks")
            .map(Value::take)
            .ok_or_else(|| Error::Protocol("reply has no `tasks`".into()))?;
        let tasks =
            serde_json::from_value(tasks).map_err(|e| Error::Protocol(format!("`tasks`: {e}")))?;
        let time = reply.get("time").unwrap_or(&Value::Null);
        let server_time = Option::<i64>::deserialize(time)
            .map_err(|e| Error::Protocol(format!("`time`: {e}")))?;
        if server_time.is_some_and(|time| time < 0) {
            return Err(Error::Protocol("`time`: negative".into()));
        }
        Ok(TimedTasks { tasks, server_time })
    }

    /// Ends the owner's live claim as `outcome` (`done` or `failed`); `version` is
    /// the claim's version, so a holder whose claim was taken over is refused.
    pub async fn finish_task(
        &mut self,
        id: &str,
        owner: &str,
        version: i64,
        outcome: &str,
    ) -> Result<bool, Error> {
        self.field(
            json!({"op": "finish_task", "id": id, "owner": owner,
                "version": version, "outcome": outcome}),
            "finished",
        )
        .await
    }

    /// Gives the owner's live claim back, making the task open again.
    pub async fn release_task(
        &mut self,
        id: &str,
        owner: &str,
        version: i64,
    ) -> Result<bool, Error> {
        self.field(
            json!({"op": "release_task", "id": id, "owner": owner, "version": version}),
            "released",
        )
        .await
    }

    /// Makes the task one for `assignee`, a machine or one session, or for anyone with
    /// `None`. It works on an open task, and on a claim whose lease has ended, which it
    /// also gives back: the task is then open.
    ///
    /// `expected_version` is the version you read. The version rises by one each time, so
    /// a claim or a write at the one from before is refused.
    ///
    /// False means that nothing changed: the version is another one, somebody holds the
    /// task, or it is finished or does not exist. A name that
    /// [`create_task`](Self::create_task) would refuse is [`Error::Refused`] with the code
    /// `invalid`. A server that is too old to know this request changes nothing and gives
    /// [`Error::Server`].
    pub async fn assign_task(
        &mut self,
        id: &str,
        assignee: Option<&str>,
        expected_version: i64,
    ) -> Result<bool, Error> {
        self.field(
            json!({"op": "assign_task", "id": id, "assignee": assignee,
                "expected_version": expected_version}),
            "assigned",
        )
        .await
    }

    /// Ends a task that nobody is to do, as `cancelled`. It works on an open task, also one
    /// that waits, and on a claim whose lease has ended. Tasks that wait for it go on
    /// waiting.
    ///
    /// `expected_version` is the version you read. The version rises by one.
    ///
    /// False means that nothing changed: the version is another one, somebody holds the
    /// task, or it is finished or does not exist. A server that is too old to know this
    /// request changes nothing and gives [`Error::Server`].
    pub async fn cancel_task(&mut self, id: &str, expected_version: i64) -> Result<bool, Error> {
        self.field(
            json!({"op": "cancel_task", "id": id, "expected_version": expected_version}),
            "cancelled",
        )
        .await
    }

    /// Makes a `failed` or `cancelled` task open and unowned again. Its links, brief and
    /// notes stay. A `done` task stays done.
    ///
    /// `expected_version` is the version you read. The version rises by one.
    ///
    /// False means that nothing changed: the version is another one, or the task is in
    /// another state or does not exist. A server that is too old to know this request
    /// changes nothing and gives [`Error::Server`].
    pub async fn reopen_task(&mut self, id: &str, expected_version: i64) -> Result<bool, Error> {
        self.field(
            json!({"op": "reopen_task", "id": id, "expected_version": expected_version}),
            "reopened",
        )
        .await
    }
}

fn list_request(state: Option<&str>) -> Value {
    let mut request = json!({"op": "list_tasks"});
    if let Some(state) = state {
        request["state"] = state.into();
    }
    request
}
