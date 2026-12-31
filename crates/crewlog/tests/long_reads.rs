//! A read that takes long holds up nothing else, whatever runs the futures (ADR 0089).
//! The databases are Turso's: Postgres is in `long_reads_pg.rs`.

use std::future::Future;
use std::path::PathBuf;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};

use crewlog::{Db, Failure, FailureEvent, Lesson, LessonFilter, Note, Store, connect};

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

    async fn open(&self) -> Db {
        let path = self.dir.join("crew.db").display().to_string();
        let option = if self.mvcc { "?mvcc" } else { "" };
        connect(&format!("turso://{path}{option}")).await.unwrap()
    }

    /// A database with one task and `NOTES` notes on it, each `LETTERS` times the letter `a`.
    async fn filled(&self) -> Db {
        let db = self.open().await;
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

async fn poll_once<F: Future>(f: &mut Pin<&mut F>) -> Poll<F::Output> {
    std::future::poll_fn(|cx| Poll::Ready(f.as_mut().poll(cx))).await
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
        let newest = Default::default();
        let left = [
            ("search", leaves_this_thread(|| db.search_notes("b")).await),
            (
                "pattern",
                leaves_this_thread(|| db.search_notes_pattern("b%")).await,
            ),
            ("count", leaves_this_thread(|| db.count_notes()).await),
            ("notes", leaves_this_thread(|| db.list_notes("t")).await),
            (
                "newest notes",
                leaves_this_thread(|| db.list_recent_notes(&newest)).await,
            ),
            (
                "last notes",
                leaves_this_thread(|| db.list_last_notes()).await,
            ),
            ("tasks", leaves_this_thread(|| db.list_tasks(None)).await),
            (
                "open tasks",
                leaves_this_thread(|| db.list_tasks(Some("open"))).await,
            ),
            ("snapshot", leaves_this_thread(|| db.snapshot()).await),
            (
                "rows",
                leaves_this_thread(|| db.snapshot_rows(|_| Ok(()))).await,
            ),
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

/// A connection that outlives its read keeps the database open after its last user.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_read_has_closed_its_connection_when_it_answers() {
    let open_in = |dir: &std::path::Path| {
        let files = std::fs::read_dir("/proc/self/fd").unwrap();
        let paths = files.filter_map(|f| std::fs::read_link(f.unwrap().path()).ok());
        paths.filter(|p| p.starts_with(dir)).count()
    };
    for board in Board::both("closed") {
        let mut db = board.filled().await;
        for _ in 0..20 {
            assert!(open_in(&board.dir) > 0);
            db.count_notes().await.unwrap();
            drop(db);
            assert_eq!(open_in(&board.dir), 0, "{}", board.name());
            db = board.open().await;
        }
    }
}

#[tokio::test]
async fn the_lists_of_failure_memory_leave_the_callers_thread() {
    for board in Board::both("failures") {
        let db = board.filled().await;
        for i in 0..NOTES {
            let id = format!("r{i}");
            let failure = Failure::new(&id, "t", 1, "k", "ann", 1, "x");
            db.insert_failure(&failure).await.unwrap();
            let event = FailureEvent::new(&id, "r0", 1, "solved", "ann", "");
            db.insert_failure_event(&event).await.unwrap();
            let lesson = Lesson::new(&id, &id, "web", vec![], "text");
            db.insert_lesson(&lesson).await.unwrap();
        }
        let (newest, of_web) = (Default::default(), LessonFilter::new("web"));
        for (read, left) in [
            ("failures", leaves_this_thread(|| db.list_failures()).await),
            (
                "events",
                leaves_this_thread(|| db.list_failure_events("r0")).await,
            ),
            (
                "newest failures",
                leaves_this_thread(|| db.list_recent_failures(&newest)).await,
            ),
            ("lessons", leaves_this_thread(|| db.list_lessons()).await),
            (
                "lessons of a repo",
                leaves_this_thread(|| db.list_lessons_for(&of_web)).await,
            ),
        ] {
            assert!(left, "{read}, {}", board.name());
        }
    }
}
