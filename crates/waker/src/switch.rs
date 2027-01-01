//! The switch on the board, for a person who turns it on or off for all machines.

use std::fmt;
use std::net::SocketAddr;
use std::time::Duration;

use harbormaster_client::{Client, Error, NewTask, Task};

use crate::rules::SWITCH_TASK;
use crate::{MOST_BYTES, shown, token, told};

/// Whom the switch is for: nobody. No session can be listed under this name, because of the
/// `:`, nor under one that starts with it and a `/`.
const ASSIGNEE: &str = "nobody:waker-switch";

/// Whoever waits for a stop has to learn soon that it did not work.
const PATIENCE: Duration = Duration::from_secs(30);

/// How long of that the server has to answer the token.
const TOKEN_ANSWER: Duration = Duration::from_secs(20);

/// How often the task is read again after somebody else changed it.
const TRIES: usize = 5;

/// Why the switch is not as it was asked to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchError {
    /// The server did not do it, or did not answer.
    Board(String),
    /// Somebody has claimed the switch. It is off, and open again once the claim is given
    /// back.
    Claimed(String),
    /// Its state is one that it cannot be opened from.
    Stuck(String),
    /// Others changed it again and again.
    Changing,
}

impl fmt::Display for SwitchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Board(e) => write!(f, "{e}"),
            Self::Claimed(owner) => write!(
                f,
                "{} has claimed the switch: it is off, but on again when the claim is given \
                 back; try again after that",
                shown(owner)
            ),
            Self::Stuck(state) => write!(
                f,
                "the switch is off and cannot be turned on: its task is {}",
                shown(state)
            ),
            Self::Changing => write!(f, "others keep changing the switch"),
        }
    }
}

impl std::error::Error for SwitchError {}

impl From<Error> for SwitchError {
    fn from(e: Error) -> Self {
        Self::Board(told(&e))
    }
}

/// Turns the switch off for every machine; false if it was off. A missing switch is off and
/// stays missing: it could only be made as open, which is on.
pub async fn turn_off(server: SocketAddr) -> Result<bool, SwitchError> {
    in_time(async {
        let mut client = connect(server).await?;
        for _ in 0..TRIES {
            let Some(task) = client.get_task(SWITCH_TASK).await? else {
                return Ok(false);
            };
            match task.state.as_str() {
                "done" | "failed" | "cancelled" => return Ok(false),
                _ if client.cancel_task(SWITCH_TASK, task.version).await? => return Ok(true),
                "claimed" => return Err(claimed(task)),
                _ => {}
            }
        }
        Err(SwitchError::Changing)
    })
    .await
}

/// Turns the switch on, and makes it if there is none; false if it was on. A waker that has
/// seen it off stays stopped until a person starts it on its machine.
pub async fn turn_on(server: SocketAddr) -> Result<bool, SwitchError> {
    in_time(async {
        let mut client = connect(server).await?;
        for _ in 0..TRIES {
            let changed = match client.get_task(SWITCH_TASK).await? {
                None => client.create_task(&switch()).await?.created,
                Some(task) => match task.state.as_str() {
                    "open" => return Ok(false),
                    "failed" | "cancelled" => client.reopen_task(SWITCH_TASK, task.version).await?,
                    "claimed" => return Err(claimed(task)),
                    _ => return Err(SwitchError::Stuck(task.state)),
                },
            };
            if changed {
                return Ok(true);
            }
        }
        Err(SwitchError::Changing)
    })
    .await
}

async fn connect(server: SocketAddr) -> Result<Client, SwitchError> {
    let token = token::read().map_err(SwitchError::Board)?;
    let mut client = Client::connect(server).await?;
    client.set_reply_limit(Some(MOST_BYTES));
    if let Some(token) = token {
        let shown = token::show(&mut client, server, &token, TOKEN_ANSWER).await;
        shown.map_err(|(_, why)| SwitchError::Board(why))?;
    }
    Ok(client)
}

fn switch() -> NewTask {
    let title = "Switch, not work: agents are started only while this is open";
    let mut task = NewTask::new(SWITCH_TASK, title, "harbormaster-waker");
    task.assignee = Some(ASSIGNEE.into());
    task
}

fn claimed(task: Task) -> SwitchError {
    SwitchError::Claimed(task.owner.unwrap_or_default())
}

async fn in_time(
    ask: impl Future<Output = Result<bool, SwitchError>>,
) -> Result<bool, SwitchError> {
    let answer = tokio::time::timeout(PATIENCE, ask).await;
    answer.unwrap_or_else(|_| Err(SwitchError::Board("no answer in time".into())))
}
