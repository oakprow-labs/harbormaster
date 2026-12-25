//! A read that takes long holds up nothing else, whatever runs the futures (ADR 0089).
//! The databases are Turso's: Postgres reads in processes of its own.

use std::future::Future;
use std::path::PathBuf;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};

use crewlog::{Db, Note, Store, connect};

const NOTES: usize = 40;
const LETTERS: usize = 8 * 1024;

struct Board {
    dir: PathBuf,
    mvcc: bool,
}

impl Board {
    fn both(test: &str) -> [Self; 2] {
        [false, true].map(|mvcc| {
            let name = format!("crewlog-long-{test}-{mvcc}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir, mvcc }
        })
    }

    fn name(&self) -> &str {
        if self.mvcc { "mvcc" } else { "plain" }
    }

    /// A database with one task and `NOTES` notes on it, each `LETTERS` times the letter `a`.
    async fn filled(&self) -> Db {
        let path = self.dir.join("crew.db").display().to_string();
        let option = if self.mvcc { "?mvcc" } else { "" };
        let db = connect(&format!("turso://{path}{option}")).await.unwrap();
        db.migrate().await.unwrap();
        db.insert_task("t", "work", 0).await.unwrap();
        for i in 0..NOTES {
            let note = Note::new(format!("n{i}"), 0, "ann", "k", "a".repeat(LETTERS));
            db.insert_note_on_task(&note, "t", 0).await.unwrap();
        }
        db
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A pattern that no note of `Board::filled` matches. At each of a note's letters 200
/// more are compared before that is clear, so a search reads little and takes long.
fn hopeless() -> String {
    format!("%{}_b%", "a".repeat(200))
}

async fn poll_once<F: Future>(f: &mut Pin<&mut F>) -> Poll<F::Output> {
    std::future::poll_fn(|cx| Poll::Ready(f.as_mut().poll(cx))).await
}

/// The runtime has one thread, so nothing is answered while a read keeps that busy.
#[tokio::test]
async fn short_requests_are_answered_while_a_long_read_runs() {
    for board in Board::both("order") {
        let db = board.filled().await;
        let pattern = hopeless();
        let mut search = pin!(db.search_notes_pattern(&pattern));

        let mut answered = 0;
        let found = loop {
            if let Poll::Ready(found) = poll_once(&mut search).await {
                break found.unwrap();
            }
            let task = db.get_task("t").await.unwrap();
            assert_eq!(task.map(|t| t.title).as_deref(), Some("work"));
            let note = Note::new(format!("short{answered}"), 0, "bob", "k", "b");
            db.insert_note(&note, 0).await.unwrap();
            answered += 1;
        };

        assert!(found.is_empty());
        let name = board.name();
        assert!(answered >= 20, "{name}: only {answered} before the search");
    }
}

/// Whether `read` ever goes on in another thread. One that is over at once can hide that,
/// so it gets several tries.
async fn leaves_this_thread<T, F>(read: impl Fn() -> F) -> bool
where
    F: Future<Output = Result<T, crewlog::Error>>,
{
    for _ in 0..200 {
        let mut reading = pin!(read());
        if poll_once(&mut reading).await.is_pending() {
            reading.await.unwrap();
            return true;
        }
    }
    false
}

#[tokio::test]
async fn every_read_that_grows_with_the_board_leaves_the_callers_thread() {
    for board in Board::both("each") {
        let db = board.filled().await;
        let left = [
            ("search", leaves_this_thread(|| db.search_notes("b")).await),
            (
                "pattern",
                leaves_this_thread(|| db.search_notes_pattern("b%")).await,
            ),
            ("count", leaves_this_thread(|| db.count_notes()).await),
            ("notes", leaves_this_thread(|| db.list_notes("t")).await),
            ("tasks", leaves_this_thread(|| db.list_tasks(None)).await),
            (
                "open tasks",
                leaves_this_thread(|| db.list_tasks(Some("open"))).await,
            ),
            ("snapshot", leaves_this_thread(|| db.snapshot()).await),
        ];
        for (read, left) in left {
            assert!(left, "{}: {read}", board.name());
        }
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs a future with no runtime at all.
fn block_on<F: Future>(f: F) -> F::Output {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut f = pin!(f);
    loop {
        if let Poll::Ready(out) = f.as_mut().poll(&mut Context::from_waker(&waker)) {
            return out;
        }
        thread::park();
    }
}

#[test]
fn long_reads_work_without_a_runtime() {
    for board in Board::both("bare") {
        let snapshot = block_on(async {
            let db = board.filled().await;
            assert_eq!(db.search_notes("A").await.unwrap().len(), NOTES);
            assert_eq!(db.count_notes().await.unwrap(), NOTES as i64);
            db.snapshot().await.unwrap()
        });
        assert_eq!((snapshot.tasks.len(), snapshot.notes.len()), (1, NOTES));
    }
}

/// A caller may hold the only thread that tokio has for blocking work.
#[test]
fn long_reads_need_no_thread_of_tokios() {
    for board in Board::both("pool") {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let db = runtime.block_on(board.filled());
        let handle = runtime.handle().clone();
        let counted = runtime.spawn_blocking(move || handle.block_on(db.count_notes()));
        assert_eq!(runtime.block_on(counted).unwrap().unwrap(), NOTES as i64);
    }
}
