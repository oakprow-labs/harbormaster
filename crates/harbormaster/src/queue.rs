use std::sync::Arc;

use crewlog::{Db, Error, Note, Store};
use tokio::sync::{mpsc, oneshot};

type Reply<T> = oneshot::Sender<Result<T, Error>>;

enum Job {
    InsertNote(Note, Reply<()>),
    InsertTask(String, String, Reply<()>),
    ClaimTask(String, String, i64, Reply<bool>),
    ClaimLeased(String, String, i64, i64, i64, Reply<bool>),
    RenewLease(String, String, i64, i64, i64, Reply<bool>),
    Reclaim(String, String, i64, i64, i64, Reply<bool>),
    Finish(String, String, i64, i64, String, Reply<bool>),
    Release(String, String, i64, i64, Reply<bool>),
    FencedNote(Note, String, String, i64, i64, Reply<bool>),
    #[cfg(test)]
    Crash,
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
                    Job::ClaimLeased(id, owner, v, now, ttl, r) => {
                        drop(r.send(worker.claim_task_leased(&id, &owner, v, now, ttl).await));
                    }
                    Job::RenewLease(id, owner, version, now, ttl, r) => {
                        drop(r.send(worker.renew_lease(&id, &owner, version, now, ttl).await));
                    }
                    Job::Reclaim(id, owner, version, now, ttl, r) => {
                        drop(r.send(worker.reclaim_expired(&id, &owner, version, now, ttl).await));
                    }
                    Job::Finish(id, owner, version, now, outcome, r) => {
                        drop(
                            r.send(
                                worker
                                    .finish_task(&id, &owner, version, now, &outcome)
                                    .await,
                            ),
                        );
                    }
                    Job::Release(id, owner, version, now, r) => {
                        drop(r.send(worker.release_task(&id, &owner, version, now).await));
                    }
                    Job::FencedNote(n, task, owner, version, now, r) => {
                        drop(
                            r.send(
                                worker
                                    .insert_note_fenced(&n, &task, &owner, version, now)
                                    .await,
                            ),
                        );
                    }
                    #[cfg(test)]
                    Job::Crash => panic!("writer crash for a test"),
                }
            }
        });
        Self { tx, store }
    }

    /// Resolves once the writer task has stopped, after which every write fails.
    pub async fn stopped(&self) {
        self.tx.closed().await;
    }

    #[cfg(test)]
    pub(crate) async fn crash(&self) {
        drop(self.tx.send(Job::Crash).await);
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

    pub async fn claim_task_leased(
        &self,
        id: &str,
        owner: &str,
        expected_version: i64,
        now: i64,
        ttl: i64,
    ) -> Result<bool, Error> {
        self.submit(|r| {
            Job::ClaimLeased(
                id.to_owned(),
                owner.to_owned(),
                expected_version,
                now,
                ttl,
                r,
            )
        })
        .await
    }

    pub async fn renew_lease(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
        ttl: i64,
    ) -> Result<bool, Error> {
        self.submit(|r| Job::RenewLease(id.to_owned(), owner.to_owned(), version, now, ttl, r))
            .await
    }

    pub async fn reclaim_expired(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
        ttl: i64,
    ) -> Result<bool, Error> {
        self.submit(|r| Job::Reclaim(id.to_owned(), owner.to_owned(), version, now, ttl, r))
            .await
    }

    pub async fn finish_task(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
        outcome: &str,
    ) -> Result<bool, Error> {
        self.submit(|r| {
            Job::Finish(
                id.to_owned(),
                owner.to_owned(),
                version,
                now,
                outcome.to_owned(),
                r,
            )
        })
        .await
    }

    pub async fn release_task(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
    ) -> Result<bool, Error> {
        self.submit(|r| Job::Release(id.to_owned(), owner.to_owned(), version, now, r))
            .await
    }

    pub async fn insert_note_fenced(
        &self,
        note: &Note,
        task_id: &str,
        owner: &str,
        version: i64,
        now: i64,
    ) -> Result<bool, Error> {
        self.submit(|r| {
            Job::FencedNote(
                note.clone(),
                task_id.to_owned(),
                owner.to_owned(),
                version,
                now,
                r,
            )
        })
        .await
    }
}
