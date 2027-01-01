//! Reading the board. Nothing here changes it.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use harbormaster_client::{Client, Error, Task};

use crate::config::Config;
use crate::ping;
use crate::rules::{Board, SWITCH_TASK, is_switch_on, tasks_to_count};
use crate::state::State;
use crate::{token, told};

/// A server that takes longer for one answer does not answer.
const PATIENCE: Duration = Duration::from_secs(120);

/// How long the server has to answer the token.
const TOKEN_ANSWER: Duration = Duration::from_secs(20);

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
        let token = token::read()?;
        let mut client = in_time(Client::connect(self.server)).await?;
        if let Some(token) = token {
            token::show(&mut client, self.server, &token, TOKEN_ANSWER).await?;
        }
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
        })
    }
}

impl Connection {
    pub(crate) async fn is_switch_on(&mut self) -> Result<bool, Failure> {
        Ok(is_switch_on(self.switch().await?.as_ref()))
    }

    /// The task that is the switch, if there is one.
    pub(crate) async fn switch(&mut self) -> Result<Option<Task>, Failure> {
        in_time(self.0.get_task(SWITCH_TASK)).await
    }
}

async fn in_time<T>(ask: impl Future<Output = Result<T, Error>>) -> Result<T, Failure> {
    match tokio::time::timeout(PATIENCE, ask).await {
        Ok(answer) => answer.map_err(|e| told(&e)),
        Err(_) => Err("no answer in time".into()),
    }
}
