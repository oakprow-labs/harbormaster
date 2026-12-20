use std::net::SocketAddr;

use crewlog::{Error, Note, Store, Task};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::WriterQueue;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Request {
    InsertNote {
        id: String,
        ts: i64,
        author: String,
        kind: String,
        body: String,
    },
    GetNote {
        id: String,
    },
    CountNotes,
    SearchNotes {
        keyword: String,
    },
    SearchNotesPattern {
        pattern: String,
    },
    InsertTask {
        id: String,
        title: String,
    },
    GetTask {
        id: String,
    },
    ClaimTask {
        id: String,
        owner: String,
        expected_version: i64,
    },
}

fn note_json(n: &Note) -> Value {
    json!({"id": n.id, "ts": n.ts, "author": n.author, "kind": n.kind, "body": n.body})
}

fn task_json(t: &Task) -> Value {
    json!({"id": t.id, "title": t.title, "state": t.state, "owner": t.owner, "version": t.version})
}

async fn handle(q: &WriterQueue, req: Request) -> Result<Value, Error> {
    Ok(match req {
        Request::InsertNote {
            id,
            ts,
            author,
            kind,
            body,
        } => {
            q.insert_note(&Note::new(id, ts, author, kind, body))
                .await?;
            json!({"ok": true})
        }
        Request::GetNote { id } => {
            json!({"note": q.store().get_note(&id).await?.as_ref().map(note_json)})
        }
        Request::CountNotes => json!({"count": q.store().count_notes().await?}),
        Request::SearchNotes { keyword } => {
            let notes = q.store().search_notes(&keyword).await?;
            json!({"notes": notes.iter().map(note_json).collect::<Vec<_>>()})
        }
        Request::SearchNotesPattern { pattern } => {
            let notes = q.store().search_notes_pattern(&pattern).await?;
            json!({"notes": notes.iter().map(note_json).collect::<Vec<_>>()})
        }
        Request::InsertTask { id, title } => {
            q.insert_task(&id, &title).await?;
            json!({"ok": true})
        }
        Request::GetTask { id } => {
            json!({"task": q.store().get_task(&id).await?.as_ref().map(task_json)})
        }
        Request::ClaimTask {
            id,
            owner,
            expected_version,
        } => {
            json!({"claimed": q.claim_task(&id, &owner, expected_version).await?})
        }
    })
}

async fn answer(q: &WriterQueue, line: &str) -> Value {
    match serde_json::from_str::<Request>(line) {
        Ok(req) => handle(q, req)
            .await
            .unwrap_or_else(|e| json!({"error": e.to_string()})),
        Err(e) => json!({"error": format!("bad request: {e}")}),
    }
}

async fn connection(q: WriterQueue, stream: TcpStream) {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let mut reply = answer(&q, &line).await.to_string();
        reply.push('\n');
        if write.write_all(reply.as_bytes()).await.is_err() {
            return;
        }
    }
}

/// Newline-delimited JSON over TCP, bound to loopback only.
pub struct Server {
    listener: TcpListener,
    addr: SocketAddr,
    queue: WriterQueue,
}

impl Server {
    /// Binds `addr`, which must be a loopback address (for example `127.0.0.1:0`).
    pub async fn bind(addr: &str, queue: WriterQueue) -> Result<Self, Error> {
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| Error::Backend(e.to_string()))?;
        let bound = listener
            .local_addr()
            .map_err(|e| Error::Backend(e.to_string()))?;
        if !bound.ip().is_loopback() {
            return Err(Error::Config(format!("{bound} is not a loopback address")));
        }
        Ok(Self {
            listener,
            addr: bound,
            queue,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    pub async fn serve(self) {
        while let Ok((stream, _)) = self.listener.accept().await {
            tokio::spawn(connection(self.queue.clone(), stream));
        }
    }
}
