//! Looks at the board again and again and starts agents, until it is told to stop.

use std::fmt;
use std::net::SocketAddr;
use std::path::Path;

use crate::config::Config;
use crate::state_file::StateError;

/// Why [`run`] ended with nothing wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The switch is off, or was off and no person has started this waker again since. All
    /// runs are over.
    Switch,
    /// It was asked to end, and ended its runs.
    Quit,
}

/// Why nobody is started any more.
#[derive(Debug)]
pub enum RunError {
    State(StateError),
    /// This machine has no process groups, or no `kill` program that ends one. A run could
    /// not be ended with everything it started.
    NoGroups,
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::State(e) => write!(f, "{e}"),
            Self::NoGroups if cfg!(unix) => {
                write!(f, "no `kill` program here ends a process group")
            }
            Self::NoGroups => write!(
                f,
                "agents are not started on this system: a run could not be ended with \
                 everything it started"
            ),
        }
    }
}

impl std::error::Error for RunError {}

impl From<StateError> for RunError {
    fn from(e: StateError) -> Self {
        Self::State(e)
    }
}

/// Starts the sessions of `config` when `server` has work for them. `folder` must exist; the
/// state, the lock files and the output of the runs are kept there. `say` gets each line for
/// the log.
///
/// It returns when the switch is off, when `quit` is done or when the state cannot be read
/// or written. If the server does not answer it tries again, and starts nobody meanwhile.
pub async fn run(
    server: SocketAddr,
    config: &Config,
    folder: &Path,
    say: impl FnMut(&str),
    quit: impl Future<Output = ()>,
) -> Result<End, RunError> {
    #[cfg(unix)]
    return crate::waker::run(server, config, folder, say, quit).await;
    #[cfg(not(unix))]
    {
        let _ = (server, config, folder, say, quit);
        Err(RunError::NoGroups)
    }
}
