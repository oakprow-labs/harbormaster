use std::io::Write;
use std::sync::Arc;

use crewlog::{
    Created, Db, Error, Failure, FailureEvent, Lesson, NewTask, NextFilter, NextTask, Note, Store,
};
use tokio::sync::{mpsc, oneshot};

type Reply<T> = oneshot::Sender<Result<T, Error>>;

enum Job {
    InsertNote(Note, i64, Reply<()>),
    InsertTask(String, String, i64, Reply<()>),
    CreateTask(NewTask, i64, Reply<Created>),
    ClaimLeased(String, String, i64, i64, i64, Reply<bool>),
    ClaimNext(String, NextFilter, i64, i64, Reply<Option<NextTask>>),
    RenewLease(String, String, i64, i64, i64, Reply<bool>),
    Reclaim(String, String, i64, i64, i64, Reply<bool>),
    Finish(String, String, i64, i64, String, Reply<bool>),
    Release(String, String, i64, i64, Reply<bool>),
    Assign(String, Option<String>, i64, i64, Reply<bool>),
    Cancel(String, i64, i64, Reply<bool>),
    Reopen(String, i64, i64, Reply<bool>),
    RemoveBlocker(String, String, Reply<bool>),
    RepoLimit(String, Option<i64>, Reply<()>),
    FencedNote(Note, String, String, i64, i64, Reply<bool>),
    NoteOnTask(Note, String, i64, Reply<()>),
    Failure(Failure, Reply<()>),
    FailureEvent(FailureEvent, Reply<()>),
    Lesson(Lesson, Reply<()>),
    LessonShown(String, Reply<bool>),
    #[cfg(test)]
    Crash(oneshot::Receiver<()>),
}

/// Sends every write through one task, so a plain-mode Turso database sees a
/// single writer (ADR 0002, point 6). Reads go straight to the store. The task stops
/// if the store can no longer hold its database (ADR 0058), also because a newer
/// version has upgraded it (ADR 0059).
///
/// A write whose future is dropped while it waits in the queue is not made. One that has
/// begun runs to its end, so after a time limit read the task or note to see which it was.
#[derive(Clone)]
pub struct WriterQueue {
    tx: mpsc::Sender<Job>,
    store: Arc<Db>,
}

fn closed() -> Error {
    Error::Backend("the writer queue has stopped".into())
}

/// Runs a write and sends its result back, or skips it if its caller has stopped waiting
/// already. False if this server must not write any more.
async fn answer<T>(reply: Reply<T>, write: impl Future<Output = Result<T, Error>>) -> bool {
    if reply.is_closed() {
        return true;
    }
    let result = write.await;
    let kept = match &result {
        Err(e @ (Error::NotHeld(_) | Error::Unsupported(_))) => {
            let _ = writeln!(std::io::stderr(), "harbormaster: {e}");
            false
        }
        _ => true,
    };
    drop(reply.send(result));
    kept
}

/// `ts` is this server's clock, so a failure that is sent again after a lost reply has
/// another one. The first stays, and does not make it another failure.
async fn insert_failure(store: &Db, mut failure: Failure) -> Result<(), Error> {
    let first = store.insert_failure(&failure).await;
    if !is_taken(&first) {
        return first;
    }
    let Some(stored) = store.get_failure(&failure.id).await? else {
        return first;
    };
    failure.ts = stored.ts;
    store.insert_failure(&failure).await
}

/// As [`insert_failure`], for an event.
async fn insert_failure_event(store: &Db, mut event: FailureEvent) -> Result<(), Error> {
    let first = store.insert_failure_event(&event).await;
    if !is_taken(&first) {
        return first;
    }
    let Some(stored) = store.get_failure_event(&event.id).await? else {
        return first;
    };
    event.ts = stored.ts;
    store.insert_failure_event(&event).await
}

fn is_taken(inserted: &Result<(), Error>) -> bool {
    matches!(inserted, Err(Error::Refused { code, .. }) if code == "already_exists")
}

impl WriterQueue {
    pub fn new(store: Arc<Db>) -> Self {
        let (tx, mut rx) = mpsc::channel::<Job>(256);
        let worker = Arc::clone(&store);
        tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                let kept = match job {
                    Job::InsertNote(n, now, r) => answer(r, worker.insert_note(&n, now)).await,
                    Job::InsertTask(id, title, now, r) => {
                        answer(r, worker.insert_task(&id, &title, now)).await
                    }
                    Job::CreateTask(task, now, r) => {
                        answer(r, worker.create_task(&task, now)).await
                    }
                    Job::ClaimLeased(id, owner, v, now, ttl, r) => {
                        answer(r, worker.claim_task_leased(&id, &owner, v, now, ttl)).await
                    }
                    Job::ClaimNext(owner, filter, now, ttl, r) => {
                        answer(r, worker.claim_next_task(&owner, &filter, now, ttl)).await
                    }
                    Job::RenewLease(id, owner, v, now, ttl, r) => {
                        answer(r, worker.renew_lease(&id, &owner, v, now, ttl)).await
                    }
                    Job::Reclaim(id, owner, v, now, ttl, r) => {
                        answer(r, worker.reclaim_expired(&id, &owner, v, now, ttl)).await
                    }
                    Job::Finish(id, owner, v, now, outcome, r) => {
                        answer(r, worker.finish_task(&id, &owner, v, now, &outcome)).await
                    }
                    Job::Release(id, owner, v, now, r) => {
                        answer(r, worker.release_task(&id, &owner, v, now)).await
                    }
                    Job::Assign(id, to, v, now, r) => {
                        answer(r, worker.assign_task(&id, to.as_deref(), v, now)).await
                    }
                    Job::Cancel(id, v, now, r) => answer(r, worker.cancel_task(&id, v, now)).await,
                    Job::Reopen(id, v, now, r) => answer(r, worker.reopen_task(&id, v, now)).await,
                    Job::RemoveBlocker(id, blocker, r) => {
                        answer(r, worker.remove_blocker(&id, &blocker)).await
                    }
                    Job::RepoLimit(repo, limit, r) => {
                        answer(r, worker.set_repo_limit(&repo, limit)).await
                    }
                    Job::FencedNote(n, task, owner, v, now, r) => {
                        answer(r, worker.insert_note_fenced(&n, &task, &owner, v, now)).await
                    }
                    Job::NoteOnTask(n, task, now, r) => {
                        answer(r, worker.insert_note_on_task(&n, &task, now)).await
                    }
                    Job::Failure(f, r) => answer(r, insert_failure(&worker, f)).await,
                    Job::FailureEvent(e, r) => answer(r, insert_failure_event(&worker, e)).await,
                    Job::Lesson(l, r) => answer(r, worker.insert_lesson(&l)).await,
                    Job::LessonShown(id, r) => answer(r, worker.count_lesson_shown(&id)).await,
                    #[cfg(test)]
                    Job::Crash(when) => {
                        let _ = when.await;
                        panic!("writer crash for a test")
                    }
                };
                if !kept {
                    return;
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
        self.crash_when(oneshot::channel().1).await;
    }

    /// The writer task starts no other write, and panics once `when` resolves.
    #[cfg(test)]
    pub(crate) async fn crash_when(&self, when: oneshot::Receiver<()>) {
        drop(self.tx.send(Job::Crash(when)).await);
    }

    /// The writes that wait for the writer task.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.tx.max_capacity() - self.tx.capacity()
    }

    /// Writes go where they went before, and reads go to `store`.
    #[cfg(test)]
    pub(crate) fn reading(self, store: Db) -> Self {
        let store = Arc::new(store);
        Self { store, ..self }
    }

    pub fn store(&self) -> &Db {
        &self.store
    }

    async fn submit<T>(&self, job: impl FnOnce(Reply<T>) -> Job) -> Result<T, Error> {
        let (reply, answer) = oneshot::channel();
        self.tx.send(job(reply)).await.map_err(|_| closed())?;
        answer.await.map_err(|_| closed())?
    }

    pub async fn insert_note(&self, note: &Note, now: i64) -> Result<(), Error> {
        self.submit(|r| Job::InsertNote(note.clone(), now, r)).await
    }

    pub async fn insert_task(&self, id: &str, title: &str, now: i64) -> Result<(), Error> {
        self.submit(|r| Job::InsertTask(id.to_owned(), title.to_owned(), now, r))
            .await
    }

    pub async fn create_task(&self, task: &NewTask, now: i64) -> Result<Created, Error> {
        self.submit(|r| Job::CreateTask(task.clone(), now, r)).await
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

    pub async fn claim_next_task(
        &self,
        owner: &str,
        filter: &NextFilter,
        now: i64,
        ttl: i64,
    ) -> Result<Option<NextTask>, Error> {
        self.submit(|r| Job::ClaimNext(owner.to_owned(), filter.clone(), now, ttl, r))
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

    pub async fn assign_task(
        &self,
        id: &str,
        assignee: Option<&str>,
        expected_version: i64,
        now: i64,
    ) -> Result<bool, Error> {
        self.submit(|r| {
            Job::Assign(
                id.to_owned(),
                assignee.map(str::to_owned),
                expected_version,
                now,
                r,
            )
        })
        .await
    }

    pub async fn cancel_task(
        &self,
        id: &str,
        expected_version: i64,
        now: i64,
    ) -> Result<bool, Error> {
        self.submit(|r| Job::Cancel(id.to_owned(), expected_version, now, r))
            .await
    }

    pub async fn reopen_task(
        &self,
        id: &str,
        expected_version: i64,
        now: i64,
    ) -> Result<bool, Error> {
        self.submit(|r| Job::Reopen(id.to_owned(), expected_version, now, r))
            .await
    }

    pub async fn remove_blocker(&self, id: &str, blocker: &str) -> Result<bool, Error> {
        self.submit(|r| Job::RemoveBlocker(id.to_owned(), blocker.to_owned(), r))
            .await
    }

    pub async fn set_repo_limit(&self, repo: &str, limit: Option<i64>) -> Result<(), Error> {
        self.submit(|r| Job::RepoLimit(repo.to_owned(), limit, r))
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

    pub async fn insert_note_on_task(
        &self,
        note: &Note,
        task_id: &str,
        now: i64,
    ) -> Result<(), Error> {
        self.submit(|r| Job::NoteOnTask(note.clone(), task_id.to_owned(), now, r))
            .await
    }

    /// Records a failure. One that is there already keeps its `ts`, whatever `ts` this has.
    pub async fn insert_failure(&self, failure: &Failure) -> Result<(), Error> {
        self.submit(|r| Job::Failure(failure.clone(), r)).await
    }

    /// Records an event. One that is there already keeps its `ts`, whatever `ts` this has.
    pub async fn insert_failure_event(&self, event: &FailureEvent) -> Result<(), Error> {
        self.submit(|r| Job::FailureEvent(event.clone(), r)).await
    }

    pub async fn insert_lesson(&self, lesson: &Lesson) -> Result<(), Error> {
        self.submit(|r| Job::Lesson(lesson.clone(), r)).await
    }

    pub async fn count_lesson_shown(&self, id: &str) -> Result<bool, Error> {
        self.submit(|r| Job::LessonShown(id.to_owned(), r)).await
    }
}
