//! Every request this program can send. The client is private here, so no other part can
//! use it to change the board.

use std::net::SocketAddr;
use std::time::Duration;

use harbormaster_client::{Client, Error, Task};

use crate::token;

/// One connection to the server.
pub struct Reads(Client);

impl Reads {
    /// Connects to `server`; no reply may be longer than `reply_limit` bytes.
    pub async fn connect(server: SocketAddr, reply_limit: usize) -> Result<Self, Error> {
        let mut client = Client::connect(server).await?;
        client.set_reply_limit(Some(reply_limit));
        Ok(Self(client))
    }

    /// Shows the server the machine's token, which has to come before anything is read.
    pub async fn show_token(
        &mut self,
        server: SocketAddr,
        token: &str,
        limit: Duration,
    ) -> Result<(), (Option<Error>, String)> {
        token::show(&mut self.0, server, token, limit).await
    }

    pub async fn list_tasks(&mut self) -> Result<Vec<Task>, Error> {
        self.0.list_tasks(None).await
    }
}
