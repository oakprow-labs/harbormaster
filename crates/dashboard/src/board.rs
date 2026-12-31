//! The server's tasks, in one copy that everyone who looks at the page shares.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use harbormaster_client::{Error, NoteSummary, Task};
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout, timeout_at};

use crate::reads::Reads;

/// A copy is read again once it is this old, counted from the end of the last read.
pub const MAX_AGE: Duration = Duration::from_secs(5);
/// The time to connect to the server.
pub const CONNECT_TIME: Duration = Duration::from_secs(5);
/// The time for a whole read, connecting and a second attempt included.
pub const READ_TIME: Duration = Duration::from_secs(10);
/// The most a read waits for the notes, so that the tasks are not held back for them.
pub const NOTES_TIME: Duration = Duration::from_secs(2);
/// How much each reply of a read may bring, in bytes: 16 MiB.
pub const MAX_READ: usize = 16 * 1024 * 1024;

/// How many of the newest notes a read asks for, the most that the server gives.
pub const NEWEST_NOTES: u8 = 200;

/// The last note on a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskNote {
    /// The start of its body.
    pub text: String,
    pub author: String,
    /// Unix seconds by the server's clock. `None` if the server did not keep it.
    pub received_at: Option<i64>,
}

/// What the newest notes of the board say about its tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastNotes {
    pub by_task: HashMap<String, TaskNote>,
    /// Whether these were all notes. If not, a task without one here can have an older one.
    pub all: bool,
}

/// The tasks of one whole read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// In order of id.
    pub tasks: Vec<Task>,
    /// `None` if the server did not give its notes.
    pub last_notes: Option<LastNotes>,
    /// Unix seconds by this machine's clock, taken before the read.
    pub now: i64,
    /// The same moment, to tell how old the copy is even if that clock is set.
    pub began: Instant,
}

/// Why a read failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// No connection within [`CONNECT_TIME`].
    Unreachable,
    /// The connection ended before the whole reply.
    Cut,
    /// The read was not over within [`READ_TIME`].
    Slow,
    /// The reply was longer than [`MAX_READ`].
    TooLarge,
    /// The server answered that it failed.
    Refused,
    /// The reply was not a list of tasks.
    Wrong,
}

impl Trouble {
    /// What the page says. It never holds text from the server.
    pub fn text(self) -> &'static str {
        match self {
            Self::Unreachable => "Cannot reach the board",
            Self::Cut => "Cannot read the whole board: the connection was lost",
            Self::Slow => "Cannot read the whole board: the server took too long",
            Self::TooLarge => "Cannot read the whole board: too large",
            Self::Refused => "Cannot read the whole board: the server reported an error",
            Self::Wrong => "Cannot read the whole board: the server did not answer with tasks",
        }
    }
}

/// What there is to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum View {
    /// The last read went well.
    Current(Arc<Snapshot>),
    /// The last read failed.
    Failed {
        trouble: Trouble,
        /// The last whole copy, if there was one.
        last: Option<Arc<Snapshot>>,
    },
}

/// The tasks of one server.
pub struct Board {
    server: SocketAddr,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The connection of the last read, if that went well.
    kept: Option<Reads>,
    /// What the last read led to, and when it ended.
    shown: Option<(Arc<View>, Instant)>,
}

impl Board {
    /// Does not connect yet.
    pub fn new(server: SocketAddr) -> Self {
        Self {
            server,
            state: Mutex::default(),
        }
    }

    /// Gives the shared copy. If the last read ended [`MAX_AGE`] ago or earlier, the tasks
    /// are read again first; whoever asks meanwhile waits and gets the same copy. Each read
    /// gives a new `Arc`, and all who share that read get a clone of it.
    pub async fn look(&self) -> Arc<View> {
        let mut state = self.state.lock().await;
        if let Some((view, ended)) = &state.shown
            && ended.elapsed() < MAX_AGE
        {
            return Arc::clone(view);
        }
        // Taken out, so a look that is dropped midway also drops the connection, on which
        // a reply may still come.
        let kept = state.kept.take();
        let view = match self.read(kept).await {
            Ok((connection, snapshot)) => {
                state.kept = connection.is_usable().then_some(connection);
                View::Current(Arc::new(snapshot))
            }
            Err(trouble) => View::Failed {
                trouble,
                last: match state.shown.as_ref().map(|(view, _)| &**view) {
                    Some(View::Current(last)) => Some(Arc::clone(last)),
                    Some(View::Failed { last, .. }) => last.clone(),
                    None => None,
                },
            },
        };
        let view = Arc::new(view);
        state.shown = Some((Arc::clone(&view), Instant::now()));
        view
    }

    async fn read(&self, kept: Option<Reads>) -> Result<(Reads, Snapshot), Trouble> {
        let (now, began) = (unix_now(), Instant::now());
        let end = began + READ_TIME;
        let (mut connection, tasks) = timeout_at(end, self.list_tasks(kept))
            .await
            .unwrap_or(Err(Trouble::Slow))?;
        // The tasks are worth showing without the notes.
        let notes_end = end.min(Instant::now() + NOTES_TIME);
        let last = timeout_at(notes_end, last_notes_from(&mut connection)).await;
        let snapshot = Snapshot {
            tasks,
            last_notes: last.ok().and_then(Result::ok),
            now,
            began,
        };
        Ok((connection, snapshot))
    }

    /// Asks on the kept connection, and once more on a new one if that has died.
    async fn list_tasks(&self, kept: Option<Reads>) -> Result<(Reads, Vec<Task>), Trouble> {
        if let Some(mut kept) = kept {
            match kept.list_tasks().await.map_err(trouble) {
                Ok(tasks) => return Ok((kept, tasks)),
                Err(Trouble::Cut) => {}
                Err(other) => return Err(other),
            }
        }
        let connecting = Reads::connect(self.server, MAX_READ);
        let Ok(Ok(mut connection)) = timeout(CONNECT_TIME, connecting).await else {
            return Err(Trouble::Unreachable);
        };
        let tasks = connection.list_tasks().await.map_err(trouble)?;
        Ok((connection, tasks))
    }
}

/// Asks for the last note of each task. A server that is too old answers `unknown
/// variant`; its newest notes are asked for instead, as before (ADR 0165).
async fn last_notes_from(connection: &mut Reads) -> Result<LastNotes, Error> {
    match connection.list_last_notes().await {
        Ok(notes) => Ok(collect_last_notes(notes, true)),
        Err(Error::Server(said))
            if said.starts_with("bad request: unknown variant `list_last_notes`") =>
        {
            let newest = connection.list_recent_notes(NEWEST_NOTES.into()).await?;
            let all = newest.len() < usize::from(NEWEST_NOTES);
            Ok(collect_last_notes(newest, all))
        }
        Err(e) => Err(e),
    }
}

/// The first note of a task is its last one, and `all` says whether these were all notes.
fn collect_last_notes(notes: Vec<NoteSummary>, all: bool) -> LastNotes {
    let mut by_task = HashMap::new();
    for note in notes {
        if let Some(task) = note.task {
            by_task.entry(task).or_insert(TaskNote {
                text: note.body_start,
                author: note.author,
                received_at: note.received_at,
            });
        }
    }
    LastNotes { by_task, all }
}

fn trouble(error: Error) -> Trouble {
    match error {
        Error::ReplyTooLarge { .. } => Trouble::TooLarge,
        Error::Server(_) | Error::Refused { .. } => Trouble::Refused,
        // The client's word for a reply that is not UTF-8.
        Error::Io(e) if e.kind() == ErrorKind::InvalidData => Trouble::Wrong,
        Error::Io(_) | Error::Closed => Trouble::Cut,
        _ => Trouble::Wrong,
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}
