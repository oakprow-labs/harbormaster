//! Checkpoints and other work take turns. Each test stops a flush to the disk that Turso
//! makes while it holds a lock, and lets it go when the test says so, so the lock is held
//! for as long as needed however fast the disk is.

use std::path::PathBuf;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::time::timeout;
use turso::core::io::FileSyncType;
use turso::core::{
    Buffer, Clock, Completion, File, IO, MonotonicInstant, OpenFlags, PlatformIO, Result,
    WallClockInstant,
};

use super::*;

/// Longer than the 635 ms that the 8 attempts wait.
const HELD: Duration = Duration::from_millis(1200);

/// The next flush of a file whose name ends like this says that it is there and waits.
type Trap = Mutex<Option<(&'static str, Sender<()>, Receiver<()>)>>;

struct SlowFile {
    name: String,
    file: Arc<dyn File>,
    trap: Arc<Trap>,
}

impl File for SlowFile {
    fn lock_file(&self, exclusive: bool) -> Result<()> {
        self.file.lock_file(exclusive)
    }
    fn unlock_file(&self) -> Result<()> {
        self.file.unlock_file()
    }
    fn pread(&self, pos: u64, c: Completion) -> Result<Completion> {
        self.file.pread(pos, c)
    }
    fn pwrite(&self, pos: u64, buffer: Arc<Buffer>, c: Completion) -> Result<Completion> {
        self.file.pwrite(pos, buffer, c)
    }
    fn pwritev(&self, pos: u64, buffers: Vec<Arc<Buffer>>, c: Completion) -> Result<Completion> {
        self.file.pwritev(pos, buffers, c)
    }
    fn sync(&self, c: Completion, sync_type: FileSyncType) -> Result<Completion> {
        let caught = self
            .trap
            .lock()
            .unwrap()
            .take_if(|(ending, ..)| self.name.ends_with(*ending));
        if let Some((_, there, go)) = caught {
            there.send(()).unwrap();
            // An error means that the test has ended.
            let _ = go.recv();
        }
        self.file.sync(c, sync_type)
    }
    fn size(&self) -> Result<u64> {
        self.file.size()
    }
    fn truncate(&self, len: u64, c: Completion) -> Result<Completion> {
        self.file.truncate(len, c)
    }
}

struct SlowIo {
    io: PlatformIO,
    trap: Arc<Trap>,
}

impl Clock for SlowIo {
    fn current_time_monotonic(&self) -> MonotonicInstant {
        self.io.current_time_monotonic()
    }
    fn current_time_wall_clock(&self) -> WallClockInstant {
        self.io.current_time_wall_clock()
    }
}

impl IO for SlowIo {
    fn open_file(&self, path: &str, flags: OpenFlags, direct: bool) -> Result<Arc<dyn File>> {
        Ok(Arc::new(SlowFile {
            name: path.to_owned(),
            file: self.io.open_file(path, flags, direct)?,
            trap: Arc::clone(&self.trap),
        }))
    }
    fn remove_file(&self, path: &str) -> Result<()> {
        self.io.remove_file(path)
    }
    fn step(&self) -> Result<()> {
        self.io.step()
    }
    fn cancel(&self, c: &[Completion]) -> Result<()> {
        self.io.cancel(c)
    }
    fn drain_completions(&self, c: &[Completion]) -> Result<()> {
        self.io.drain_completions(c)
    }
}

struct Board {
    folder: PathBuf,
    store: Arc<TursoStore>,
    trap: Arc<Trap>,
}

impl Drop for Board {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// A call that is stopped in a flush, on a thread of its own.
struct Held {
    go: Sender<()>,
    call: JoinHandle<Result<(), Error>>,
}

impl Held {
    fn finish(self) {
        self.go.send(()).unwrap();
        self.call.join().unwrap().unwrap();
    }
}

impl Board {
    /// A board with the open task `t` and the note `n`.
    async fn new(test: &str, mvcc: bool) -> Self {
        let board = Self::empty(test, mvcc).await;
        board.store.insert_task("t", "work", 0).await.unwrap();
        let note = Note::new("n", 0, "ann", "k", "body");
        board.store.insert_note(&note, 0).await.unwrap();
        board
    }

    async fn empty(test: &str, mvcc: bool) -> Self {
        Self::waiting(test, mvcc, WAIT_FOR_WRITES).await
    }

    /// A board whose checkpoints wait this long for writes on plain WAL.
    async fn waiting(test: &str, mvcc: bool, wait_for_writes: Duration) -> Self {
        let name = format!("crewlog-turns-{test}-{mvcc}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("crew.db").display().to_string();
        if mvcc {
            drop(TursoStore::open_mvcc(&path).await.unwrap());
        }
        let trap = Arc::new(Trap::default());
        let io = SlowIo {
            io: PlatformIO::new().unwrap(),
            trap: Arc::clone(&trap),
        };
        let builder = turso::Builder::new_local(&path).with_io_impl(Arc::new(io));
        let mut store = TursoStore::from_builder(builder).await.unwrap();
        store.wait_for_writes = wait_for_writes;
        let store = Arc::new(store);
        store.migrate().await.unwrap();
        Self {
            folder,
            store,
            trap,
        }
    }

    /// Stops the next flush of the file `ending`. The first end says that it is there,
    /// and the second lets it go.
    fn trap_flush(&self, ending: &'static str) -> (Receiver<()>, Sender<()>) {
        let (there, caught) = channel();
        let (go, gone) = channel();
        *self.trap.lock().unwrap() = Some((ending, there, gone));
        (caught, go)
    }

    /// Makes `call` and returns once it is stopped in its flush of the file `ending`.
    fn hold<F>(&self, ending: &'static str, call: F) -> Held
    where
        F: AsyncFnOnce(Arc<TursoStore>) -> Result<(), Error> + Send + 'static,
    {
        let (caught, go) = self.trap_flush(ending);
        let store = Arc::clone(&self.store);
        let call = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(call(store))
        });
        caught
            .recv_timeout(Duration::from_secs(60))
            .expect("no flush of that file");
        Held { go, call }
    }

    /// A checkpoint that holds its locks, stopped as it flushes the database file.
    fn hold_checkpoint(&self) -> Held {
        self.hold("crew.db", async |s| s.checkpoint().await)
    }
}

/// Waits for `calls`, which must not be answered while `held` is, and then lets go.
async fn answered_after<F: Future>(held: Held, mut calls: Pin<&mut F>) -> F::Output
where
    F::Output: std::fmt::Debug,
{
    if let Ok(answer) = timeout(HELD, &mut calls).await {
        panic!("answered while the lock was held: {answer:?}");
    }
    held.finish();
    calls.await
}

async fn writes_and_claim_wait_for_a_checkpoint(mvcc: bool) {
    let board = Board::new("writes", mvcc).await;
    let s = &board.store;
    let held = board.hold_checkpoint();
    let later = Note::new("later", 0, "bob", "k", "body");
    let calls = pin!(async {
        tokio::join!(
            s.insert_note(&later, 1),
            s.claim_task_leased("t", "bob", 0, 1, 10)
        )
    });
    let (note, claim) = answered_after(held, calls).await;
    note.unwrap();
    assert!(claim.unwrap());
    s.checkpoint().await.unwrap();
}

#[tokio::test]
async fn a_long_checkpoint_refuses_no_write_or_claim_on_plain_wal() {
    writes_and_claim_wait_for_a_checkpoint(false).await;
}

#[tokio::test]
async fn a_long_checkpoint_refuses_no_write_or_claim_in_mvcc_mode() {
    writes_and_claim_wait_for_a_checkpoint(true).await;
}

#[tokio::test]
async fn a_long_checkpoint_refuses_no_restore() {
    for mvcc in [false, true] {
        let source = Board::new("restore-from", mvcc).await;
        let saved = source.store.snapshot().await.unwrap();
        let board = Board::empty("restore-into", mvcc).await;
        let s = &board.store;
        let held = board.hold_checkpoint();
        let calls = pin!(s.restore(&saved, 1));
        answered_after(held, calls).await.unwrap();
        assert!(s.get_task("t").await.unwrap().is_some(), "mvcc {mvcc}");
    }
}

#[tokio::test]
async fn a_long_checkpoint_refuses_no_read_in_mvcc_mode() {
    let board = Board::new("reads", true).await;
    let s = &board.store;
    let held = board.hold_checkpoint();
    let calls = pin!(async {
        tokio::join!(
            s.get_task("t"),
            s.get_note("n"),
            s.count_notes(),
            s.list_tasks(None),
            s.search_notes("body"),
            s.snapshot(),
        )
    });
    let (task, note, count, tasks, found, snapshot) = answered_after(held, calls).await;
    assert!(task.unwrap().is_some());
    assert!(note.unwrap().is_some());
    assert_eq!(count.unwrap(), 1);
    assert_eq!(tasks.unwrap().len(), 1);
    assert_eq!(found.unwrap().len(), 1);
    assert_eq!(snapshot.unwrap().tasks.len(), 1);
}

#[tokio::test]
async fn a_long_checkpoint_holds_up_no_read_on_plain_wal() {
    let board = Board::new("plain-reads", false).await;
    let s = &board.store;
    let held = board.hold_checkpoint();
    let read = timeout(Duration::from_secs(60), s.get_task("t")).await;
    assert!(read.unwrap().unwrap().is_some());
    assert_eq!(s.count_notes().await.unwrap(), 1);
    held.finish();
}

#[tokio::test]
async fn a_waiting_write_that_is_dropped_stores_nothing_and_blocks_nobody() {
    for mvcc in [false, true] {
        let board = Board::new("dropped", mvcc).await;
        let s = &board.store;
        let held = board.hold_checkpoint();
        let dropped = Note::new("dropped", 0, "bob", "k", "body");
        let waited = timeout(HELD, s.insert_note(&dropped, 1)).await;
        assert!(waited.is_err(), "mvcc {mvcc}: {waited:?}");
        held.finish();
        assert!(s.get_note("dropped").await.unwrap().is_none());
        s.insert_note(&Note::new("next", 0, "bob", "k", "body"), 1)
            .await
            .unwrap();
        s.checkpoint().await.unwrap();
    }
}

/// On plain WAL only writes hold a checkpoint up for sure, and it waits for them.
#[tokio::test]
async fn a_checkpoint_on_plain_wal_waits_for_a_long_write() {
    let board = Board::new("long-write", false).await;
    let s = &board.store;
    let held = board.hold("crew.db-wal", async |s| {
        s.insert_task("slow", "work", 1).await
    });
    let calls = pin!(s.checkpoint());
    answered_after(held, calls).await.unwrap();
    assert!(s.get_task("slow").await.unwrap().is_some());
}

/// A search, and a backup, can take far longer than a checkpoint.
#[tokio::test]
async fn a_long_read_in_mvcc_mode_makes_no_write_wait_for_a_checkpoint() {
    const ENDLESS: &str = "WITH RECURSIVE n (i, first) AS (
        SELECT COUNT(*), 1 FROM notes UNION ALL SELECT i + 1, 0 FROM n
    ) SELECT i FROM n WHERE first = 1";

    let board = Board::new("long-read", true).await;
    let s = &board.store;
    let (begun, first) = channel();
    let mut read = pin!(s.aside(&s.searches, async move |conn| {
        let mut rows = conn.query(ENDLESS, ()).await?;
        rows.next().await?;
        let _ = begun.send(());
        rows.next().await
    }));
    assert!(timeout(Duration::ZERO, &mut read).await.is_err());
    first.recv().unwrap();
    assert!(s.turns.try_write().is_err(), "the read gave its turn away");

    let checkpoint = tokio::spawn({
        let s = Arc::clone(s);
        async move { s.checkpoint().await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    for i in 0..5 {
        let note = Note::new(format!("during{i}"), 0, "bob", "k", "body");
        let written = timeout(Duration::from_secs(30), s.insert_note(&note, 1)).await;
        written.expect("the write waited").unwrap();
    }
    // The read is still at work, so the checkpoint fails as it did before.
    let failed = timeout(Duration::from_secs(30), checkpoint).await;
    let failed = failed.expect("the checkpoint waited").unwrap();
    assert!(matches!(failed, Err(Error::Busy { .. })), "{failed:?}");
}

async fn poll_once<F: Future>(mut call: Pin<&mut F>) -> Poll<F::Output> {
    std::future::poll_fn(|cx| Poll::Ready(call.as_mut().poll(cx))).await
}

async fn until(mut true_now: impl FnMut() -> bool) {
    let wait = async {
        while !true_now() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    timeout(Duration::from_secs(30), wait)
        .await
        .expect("never true");
}

/// As in a `select!` whose other branch writes: the checkpoint waits for its turn and is
/// not polled until the write has returned.
#[tokio::test]
async fn a_checkpoint_that_is_not_polled_stops_no_write() {
    let board = Board::new("unpolled-checkpoint", false).await;
    let s = &board.store;
    let held = board.hold("crew.db-wal", async |s| {
        s.insert_task("slow", "work", 1).await
    });
    let mut checkpoint = pin!(s.checkpoint());
    for _ in 0..2 {
        assert!(poll_once(checkpoint.as_mut()).await.is_pending());
    }
    until(|| s.turns.try_read().is_err()).await;
    held.finish();

    let note = Note::new("own", 0, "bob", "k", "body");
    let written = timeout(Duration::from_secs(30), s.insert_note(&note, 1)).await;
    written.expect("stopped by the checkpoint").unwrap();
    checkpoint.await.unwrap();
}

/// The other way round: a write was given its turn after a checkpoint and is not polled
/// until a second write has returned. Here the checkpoint gives up, so that the second
/// write can go.
#[tokio::test]
async fn a_checkpoint_gives_up_on_a_write_that_has_its_turn_and_is_not_polled() {
    let board = Board::waiting("unpolled-write", false, Duration::from_millis(50)).await;
    let s = &board.store;
    let held = board.hold_checkpoint();
    let first = Note::new("first", 0, "bob", "k", "body");
    let mut write = pin!(s.insert_note(&first, 1));
    for _ in 0..2 {
        let polled = std::future::poll_fn(|cx| Poll::Ready(write.as_mut().poll(cx)));
        assert!(polled.await.is_pending());
    }
    held.finish();

    let second = Note::new("second", 0, "bob", "k", "body");
    let others = async { tokio::join!(s.checkpoint(), s.insert_note(&second, 1)) };
    let others = timeout(Duration::from_secs(60), others).await;
    let (checkpoint, written) = others.expect("stopped for ever");
    assert!(
        matches!(checkpoint, Err(Error::Busy { .. })),
        "{checkpoint:?}"
    );
    written.unwrap();
    write.await.unwrap();
}

#[tokio::test]
async fn a_waiting_checkpoint_that_is_dropped_holds_up_no_write() {
    let board = Board::waiting("dropped-checkpoint", false, Duration::from_secs(600)).await;
    let s = &board.store;
    let held = board.hold("crew.db-wal", async |s| {
        s.insert_task("slow", "work", 1).await
    });
    {
        let mut checkpoint = pin!(s.checkpoint());
        for _ in 0..2 {
            assert!(poll_once(checkpoint.as_mut()).await.is_pending());
        }
        until(|| s.turns.try_read().is_err()).await;
    }
    // The write is still at work, and new ones no longer wait behind the checkpoint.
    until(|| s.turns.try_read().is_ok()).await;
    held.finish();
}

/// Another store's write holds the file, so this one's is refused and pauses before it
/// tries again. A checkpoint must be able to take its turn then.
#[tokio::test]
async fn a_write_keeps_no_turn_through_a_retry_pause() {
    let board = Board::new("retry-pause", false).await;
    let s = &board.store;
    let path = board.folder.join("crew.db").display().to_string();
    let other = TursoStore::open(&path).await.unwrap();
    other.conn.execute("BEGIN IMMEDIATE", ()).await.unwrap();

    let attempts = AtomicU32::new(0);
    let mut write = pin!(s.writing(|| async {
        let out = s.conn.execute("DELETE FROM notes", ()).await;
        attempts.fetch_add(1, Ordering::Relaxed);
        out
    }));
    // Once an attempt has ended and the call has not, it is in a pause.
    while attempts.load(Ordering::Relaxed) == 0 {
        assert!(poll_once(write.as_mut()).await.is_pending());
    }
    assert!(s.turns.try_write().is_ok(), "the turn was kept");

    other.conn.execute("COMMIT", ()).await.unwrap();
    assert_eq!(write.await.unwrap(), 1);
}

/// As at a stop: the scheduled checkpoint is dropped while it works, and the last one
/// is made at once.
#[tokio::test]
async fn a_checkpoint_waits_for_one_that_was_dropped_at_work() {
    for mvcc in [false, true] {
        let board = Board::new("dropped-at-work", mvcc).await;
        let s = &board.store;
        let (caught, go) = board.trap_flush("crew.db");
        {
            let mut first = pin!(s.checkpoint());
            for _ in 0..2 {
                assert!(poll_once(first.as_mut()).await.is_pending());
            }
            caught
                .recv_timeout(Duration::from_secs(60))
                .expect("no flush of that file");
        }
        let mut last = pin!(s.checkpoint());
        if let Ok(answer) = timeout(HELD, &mut last).await {
            panic!("mvcc {mvcc}: answered during the first: {answer:?}");
        }
        go.send(()).unwrap();
        last.await.unwrap();
    }
}

/// An empty file that is there gets its mode in place, after the store has read it.
#[tokio::test]
async fn a_store_that_switched_an_empty_file_to_mvcc_knows_its_mode() {
    let board = Board::empty("in-place", false).await;
    let path = board.folder.join("empty.db");
    std::fs::write(&path, "").unwrap();
    let store = TursoStore::open_mvcc(&path.display().to_string())
        .await
        .unwrap();
    assert!(store.is_mvcc());
}
