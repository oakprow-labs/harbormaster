//! Reading the board. Nothing here changes it.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use harbormaster_client::{Client, Error, Task};

use crate::config::Config;
use crate::ping;
use crate::rules::{Board, SWITCH_TASK, is_switch_on, tasks_to_count};
use crate::shown;
use crate::state::State;

/// A server that takes longer for one answer does not answer.
const PATIENCE: Duration = Duration::from_secs(120);

/// The longest answer that is read.
const MOST_BYTES: usize = 64 * 1024 * 1024;

/// A list that can be longer than that: what it is, and what a person can do then.
struct List {
    name: &'static str,
    help: &'static str,
}

const PINGS: List = List {
    name: "the pings on the board",
    help: "no note is ever removed, see Known limits in docs/WAKER.md",
};
const OPEN_TASKS: List = List {
    name: "the open tasks",
    help: "cancel the ones that nobody is to do",
};
const CLAIMED_TASKS: List = List {
    name: "the claimed tasks",
    help: "see Known limits in docs/WAKER.md",
};

pub(crate) struct Reader {
    server: SocketAddr,
    /// The tasks that have more pings than any session allows. Notes are never removed, so
    /// they need not be counted again.
    full: BTreeMap<String, usize>,
}

/// One connection, for one look at the board.
pub(crate) struct Connection(Client);

/// A text that can be logged.
pub(crate) type Failure = String;

impl Reader {
    pub(crate) fn new(server: SocketAddr) -> Self {
        Self {
            server,
            full: BTreeMap::new(),
        }
    }

    pub(crate) async fn connect(&self) -> Result<Connection, Failure> {
        let mut client = in_time(Client::connect(self.server)).await?;
        client.set_reply_limit(Some(MOST_BYTES));
        Ok(Connection(client))
    }

    /// Everything but the switch, which has just been seen on.
    pub(crate) async fn board(
        &mut self,
        connection: &mut Connection,
        config: &Config,
        state: &State,
    ) -> Result<Board, Failure> {
        let names = config.sessions.iter().map(|session| session.name.as_str());
        let pattern = ping::search_pattern(names);
        // Claimed first: a claim made between the two is then in neither list.
        let client = &mut connection.0;
        let ask = client.list_tasks_with_time(Some("claimed"));
        let claimed = listed(ask, &CLAIMED_TASKS).await?;
        let open_tasks = listed(client.list_tasks(Some("open")), &OPEN_TASKS).await?;
        let notes = listed(client.search_notes_pattern(&pattern), &PINGS).await?;
        let limits = config.sessions.iter().map(|s| s.limits.pings_per_task);
        let highest = limits.max().unwrap_or(0) as usize;
        let mut pings_on_task = BTreeMap::new();
        for task in tasks_to_count(config, state, &notes) {
            let count = match self.full.get(&task) {
                Some(count) => *count,
                None => self.count_pings(connection, &task).await?,
            };
            if count > highest {
                self.full.insert(task.clone(), count);
            }
            pings_on_task.insert(task, count);
        }
        Ok(Board {
            switch_on: true,
            open_tasks,
            notes,
            pings_on_task,
            claimed_tasks: claimed.tasks,
            server_time: claimed.server_time,
        })
    }

    /// How many pings the task has. Its notes can be too long for one answer, also when few
    /// of them are pings, and notes are never removed. The pings of the whole board are then
    /// asked for instead, which have all of this task's among them.
    async fn count_pings(&self, connection: &mut Connection, task: &str) -> Result<usize, Failure> {
        match answer(connection.0.list_notes(task)).await? {
            Err(Error::ReplyTooLarge { .. }) => {
                // The rest of the answer is unread.
                *connection = self.connect().await?;
                let every_ping = ping::search_pattern([]);
                let ask = connection.0.search_notes_pattern(&every_ping);
                let mut notes = listed(ask, &PINGS).await?;
                notes.retain(|note| note.task.as_deref() == Some(task));
                Ok(ping::count(&notes))
            }
            notes => Ok(ping::count(&notes.map_err(failure)?)),
        }
    }
}

impl Connection {
    pub(crate) async fn is_switch_on(&mut self) -> Result<bool, Failure> {
        Ok(is_switch_on(self.switch().await?.as_ref()))
    }

    /// Whether the task is still as `board` has it: nobody claimed, took over, renewed or
    /// changed it since.
    pub(crate) async fn is_as_seen(&mut self, id: &str, board: &Board) -> Result<bool, Failure> {
        let Some(task) = in_time(self.0.get_task(id)).await? else {
            return Ok(false);
        };
        let mut seen = board.open_tasks.iter().chain(&board.claimed_tasks);
        Ok(seen.any(|seen| as_it_stands(seen) == as_it_stands(&task)))
    }

    /// The task that is the switch, if there is one.
    pub(crate) async fn switch(&mut self) -> Result<Option<Task>, Failure> {
        in_time(self.0.get_task(SWITCH_TASK)).await
    }
}

/// What says who may work on a task.
fn as_it_stands(task: &Task) -> impl PartialEq + '_ {
    let Task {
        id,
        state,
        version,
        owner,
        assignee,
        lease_until,
        ..
    } = task;
    (id, state, version, owner, assignee, lease_until)
}

async fn in_time<T>(ask: impl Future<Output = Result<T, Error>>) -> Result<T, Failure> {
    answer(ask).await?.map_err(failure)
}

/// Like [`in_time`], for a list: one that is too long is named.
async fn listed<T>(ask: impl Future<Output = Result<T, Error>>, list: &List) -> Result<T, Failure> {
    answer(ask).await?.map_err(|e| match e {
        Error::ReplyTooLarge { .. } => format!("{}: {e}; {}", list.name, list.help),
        e => failure(e),
    })
}

/// What the server said, if it did in time.
async fn answer<T>(
    ask: impl Future<Output = Result<T, Error>>,
) -> Result<Result<T, Error>, Failure> {
    let answer = tokio::time::timeout(PATIENCE, ask).await;
    answer.map_err(|_| "no answer in time".into())
}

fn failure(error: Error) -> Failure {
    shown(&error.to_string())
}
