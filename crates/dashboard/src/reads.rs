//! Every request this program can send. The client is private here, so no other part can
//! use it to change the board.

use std::net::SocketAddr;

use harbormaster_client::{Client, Error, NoteFilter, NoteSummary, Task};

/// One connection to the server.
pub struct Reads(Client);

impl Reads {
    /// Connects to `server`; no reply may be longer than `reply_limit` bytes.
    pub async fn connect(server: SocketAddr, reply_limit: usize) -> Result<Self, Error> {
        let mut client = Client::connect(server).await?;
        client.set_reply_limit(Some(reply_limit));
        Ok(Self(client))
    }

    pub async fn list_tasks(&mut self) -> Result<Vec<Task>, Error> {
        self.0.list_tasks(None).await
    }

    /// The newest `limit` notes of the whole board, the newest first.
    pub async fn list_recent_notes(&mut self, limit: i64) -> Result<Vec<NoteSummary>, Error> {
        let mut filter = NoteFilter::default();
        filter.limit = Some(limit);
        self.0.list_recent_notes(&filter).await
    }

    /// The last note of each task that has one.
    pub async fn list_last_notes(&mut self) -> Result<Vec<NoteSummary>, Error> {
        self.0.list_last_notes().await
    }

    /// False once a reply was not read to its end. Connect again.
    pub fn is_usable(&self) -> bool {
        self.0.is_usable()
    }
}
