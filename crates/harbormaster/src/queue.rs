use std::sync::Arc;

use crewlog::{Db, Error, Note, Store};
use tokio::sync::{mpsc, oneshot};

type Reply<T> = oneshot::Sender<Result<T, Error>>;

enum Job {
    InsertNote(Note, Reply<()>),
    InsertTask(String, String, Reply<()>),
    ClaimTask(String, String, i64, Reply<bool>),
}

/// Sends every write through one task, so a plain-mode Turso database sees a
/// single writer (ADR 0002, point 6). Reads go straight to the store.
#[derive(Clone)]
pub struct WriterQueue {
    tx: mpsc::Sender<Job>,
    store: Arc<Db>,
}

fn closed() -> Error {
    Error::Backend("the writer queue has stopped".into())
}

impl WriterQueue {
    pub fn new(store: Arc<Db>) -> Self {
        let (tx, mut rx) = mpsc::channel::<Job>(256);
        let worker = Arc::clone(&store);
        tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                match job {
                    Job::InsertNote(n, r) => drop(r.send(worker.insert_note(&n).await)),
                    Job::InsertTask(id, title, r) => {
                        drop(r.send(worker.insert_task(&id, &title).await));
                    }
                    Job::ClaimTask(id, owner, v, r) => {
                        drop(r.send(worker.claim_task(&id, &owner, v).await));
                    }
                }
            }
        });
        Self { tx, store }
    }

    pub fn store(&self) -> &Db {
        &self.store
    }

    async fn submit<T>(&self, job: impl FnOnce(Reply<T>) -> Job) -> Result<T, Error> {
        let (reply, answer) = oneshot::channel();
        self.tx.send(job(reply)).await.map_err(|_| closed())?;
        answer.await.map_err(|_| closed())?
    }

    pub async fn insert_note(&self, note: &Note) -> Result<(), Error> {
        self.submit(|r| Job::InsertNote(note.clone(), r)).await
    }

    pub async fn insert_task(&self, id: &str, title: &str) -> Result<(), Error> {
        self.submit(|r| Job::InsertTask(id.to_owned(), title.to_owned(), r))
            .await
    }

    pub async fn claim_task(
        &self,
        id: &str,
        owner: &str,
        expected_version: i64,
    ) -> Result<bool, Error> {
        self.submit(|r| Job::ClaimTask(id.to_owned(), owner.to_owned(), expected_version, r))
            .await
    }
}
