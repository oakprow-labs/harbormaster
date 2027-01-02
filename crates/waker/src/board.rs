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
        Connection(client): &mut Connection,
        config: &Config,
        state: &State,
    ) -> Result<Board, Failure> {
        let names = config.sessions.iter().map(|session| session.name.as_str());
        let pattern = ping::search_pattern(names);
        // Claimed first: a claim made between the two is then in neither list.
        let claimed = in_time(client.list_tasks_with_time(Some("claimed"))).await?;
        let open_tasks = in_time(client.list_tasks(Some("open"))).await?;
        let notes = in_time(client.search_notes_pattern(&pattern)).await?;
        let limits = config.sessions.iter().map(|s| s.limits.pings_per_task);
        let highest = limits.max().unwrap_or(0) as usize;
        let mut pings_on_task = BTreeMap::new();
        for task in tasks_to_count(config, state, &notes) {
            let count = match self.full.get(&task) {
                Some(count) => *count,
                None => ping::count(&in_time(client.list_notes(&task)).await?),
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
    match tokio::time::timeout(PATIENCE, ask).await {
        Ok(answer) => answer.map_err(|e| shown(&e.to_string())),
        Err(_) => Err("no answer in time".into()),
    }
}
