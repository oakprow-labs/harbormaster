//! The server's tasks, in one copy that everyone who looks at the page shares.

use std::io::{self, ErrorKind, Write};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use harbormaster_client::{Error, Task};
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout};

use crate::reads::Reads;
use crate::token;

/// A copy is read again once it is this old, counted from the end of the last read.
pub const MAX_AGE: Duration = Duration::from_secs(5);
/// The time to connect to the server.
pub const CONNECT_TIME: Duration = Duration::from_secs(5);
/// The time for a whole read, connecting and a second attempt included.
pub const READ_TIME: Duration = Duration::from_secs(10);
/// How much a read may bring, in bytes: 16 MiB.
pub const MAX_READ: usize = 16 * 1024 * 1024;

/// The tasks of one whole read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// In order of id.
    pub tasks: Vec<Task>,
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
    /// The token of this program is missing or no good, or the server did not take it.
    Token,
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
            Self::Token => {
                "Cannot read the board: something is wrong with the token of this program. \
                 Its log says why"
            }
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
    /// What the log last said is wrong with the token, until a read goes well.
    said: Option<String>,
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
        let mut why = None;
        let read = self.read(kept, &mut why).await;
        if why.is_some() && why != state.said {
            if let Some(why) = &why {
                // A log that cannot be written is no reason to stop serving.
                let _ = writeln!(io::stderr(), "harbormaster-dashboard: {why}");
            }
            state.said = why;
        }
        let view = match read {
            Ok((connection, snapshot)) => {
                state.said = None;
                state.kept = Some(connection);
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

    /// `why` gets what the log should say about the token.
    async fn read(
        &self,
        kept: Option<Reads>,
        why: &mut Option<String>,
    ) -> Result<(Reads, Snapshot), Trouble> {
        let (now, began) = (unix_now(), Instant::now());
        let (connection, tasks) = timeout(READ_TIME, self.list_tasks(kept, why))
            .await
            .unwrap_or(Err(Trouble::Slow))?;
        let snapshot = Snapshot { tasks, now, began };
        Ok((connection, snapshot))
    }

    /// Asks on the kept connection, and once more on a new one if that has died.
    async fn list_tasks(
        &self,
        kept: Option<Reads>,
        why: &mut Option<String>,
    ) -> Result<(Reads, Vec<Task>), Trouble> {
        if let Some(mut kept) = kept {
            match kept.list_tasks().await.map_err(trouble) {
                Ok(tasks) => return Ok((kept, tasks)),
                Err(Trouble::Cut) => {}
                Err(other) => return Err(other),
            }
        }
        let token = token::read().map_err(|said| {
            *why = Some(said);
            Trouble::Token
        })?;
        let connecting = Reads::connect(self.server, MAX_READ);
        let Ok(Ok(mut connection)) = timeout(CONNECT_TIME, connecting).await else {
            return Err(Trouble::Unreachable);
        };
        if let Some(token) = token {
            let shown = connection.show_token(self.server, &token, CONNECT_TIME);
            shown.await.map_err(|(error, said)| {
                *why = Some(said);
                unshown(error)
            })?;
        }
        match connection.list_tasks().await {
            Ok(tasks) => Ok((connection, tasks)),
            Err(e) if token::needs_token(&e) => {
                *why = Some(token::NEEDS_TOKEN.into());
                Err(Trouble::Token)
            }
            Err(e) => {
                // An answer that repeats the token says more than the page may.
                let said = e.to_string();
                if token::hidden(&said) != said {
                    *why = Some(format!("the server answered: {}", token::said(&said)));
                }
                Err(trouble(e))
            }
        }
    }
}

/// What a failure to show the token is to the page. A server that is slow, gone or sends
/// too much says nothing about the token.
fn unshown(error: Option<Error>) -> Trouble {
    match error.map(trouble) {
        None => Trouble::Slow,
        Some(other @ (Trouble::Cut | Trouble::TooLarge)) => other,
        Some(_) => Trouble::Token,
    }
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
