//! A write gives way before it stores anything, so a loop of writes holds up no other
//! task (ADR 0089). The databases are Turso's: Postgres writes over the network.

use std::future::Future;
use std::path::PathBuf;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

use crewlog::{NewTask, Note, Store, TursoStore};
use tokio::runtime::{Builder, Runtime};

/// A writer stops by itself after this long, so that a timer that it holds up fires in
/// the end and the test fails. No timer of tokio's can serve here.
const LIMIT: Duration = Duration::from_secs(20);

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("crewlog-way-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    async fn open(&self, mvcc: bool) -> TursoStore {
        let path = self.0.join("crew.db").display().to_string();
        if mvcc {
            TursoStore::open_mvcc(&path).await.unwrap()
        } else {
            TursoStore::open(&path).await.unwrap()
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn note(id: impl Into<String>) -> Note {
    Note::new(id, 0, "ann", "k", "body")
}

/// Writes in one task, without a pause but for one of 5 ms after `pause_after` writes,
/// while another task waits for a timer again and again.
async fn timer_and_writer(store: TursoStore, pause_after: Option<u32>) {
    let store = Arc::new(store);
    let stop = Arc::new(AtomicBool::new(false));
    let since = Instant::now();
    let writer = tokio::spawn({
        let (store, stop) = (Arc::clone(&store), Arc::clone(&stop));
        async move {
            let mut written = 0;
            while !stop.load(Ordering::Relaxed) && since.elapsed() < LIMIT {
                store
                    .insert_note(&note(format!("n{written}")), 0)
                    .await
                    .unwrap();
                written += 1;
                if pause_after == Some(written) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
            written
        }
    });
    let timer = tokio::spawn(async move {
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        since.elapsed()
    });
    let waited = timer.await.unwrap();
    stop.store(true, Ordering::Relaxed);
    assert!(writer.await.unwrap() > 0);
    assert!(
        waited < LIMIT,
        "the timer waited for the writer: {waited:?}"
    );
}

fn run(runtime: &mut Builder, test: impl Future<Output = ()>) {
    let runtime: Runtime = runtime.enable_all().build().unwrap();
    runtime.block_on(test);
}

#[test]
fn a_loop_of_writes_does_not_stop_a_timer_on_one_thread() {
    for mvcc in [false, true] {
        run(&mut Builder::new_current_thread(), async {
            let folder = Folder::new(&format!("one-{mvcc}"));
            let store = folder.open(mvcc).await;
            store.migrate().await.unwrap();
            timer_and_writer(store, None).await;
        });
    }
}

/// The writer only holds the timers up if it is the worker that watches them that it
/// stays on. A pause lets it get there, which does not happen every time, so this is
/// run again and again.
#[test]
fn a_loop_of_writes_does_not_stop_a_timer_on_two_threads() {
    for mvcc in [false, true] {
        for round in 0..10 {
            run(Builder::new_multi_thread().worker_threads(2), async {
                let folder = Folder::new(&format!("two-{mvcc}-{round}"));
                let store = folder.open(mvcc).await;
                store.migrate().await.unwrap();
                timer_and_writer(store, Some(3)).await;
            });
        }
    }
}

/// Polls `write` once, which must leave it waiting, and drops it.
async fn drop_at_first_pause<F: Future>(name: &str, write: F) {
    let mut write = pin!(write);
    let polled = std::future::poll_fn(|cx| Poll::Ready(Pin::as_mut(&mut write).poll(cx))).await;
    assert!(polled.is_pending(), "{name} did not give way");
}

#[tokio::test]
async fn a_write_that_is_dropped_at_its_first_pause_stores_nothing() {
    for mvcc in [false, true] {
        let folder = Folder::new(&format!("drop-{mvcc}"));
        let s = folder.open(mvcc).await;

        drop_at_first_pause("migrate", s.migrate()).await;
        assert!(s.count_notes().await.is_err(), "there is a table");

        s.migrate().await.unwrap();
        for id in ["open", "claimed"] {
            s.insert_task(id, "work", 0).await.unwrap();
        }
        assert!(
            s.claim_task_leased("claimed", "ann", 0, 0, 10)
                .await
                .unwrap()
        );
        let before = s.snapshot().await.unwrap();
        let new = NewTask::new("new", "work", "ann");

        drop_at_first_pause("insert_note", s.insert_note(&note("a"), 1)).await;
        drop_at_first_pause("insert_task", s.insert_task("t", "work", 1)).await;
        drop_at_first_pause("create_task", s.create_task(&new, 1)).await;
        drop_at_first_pause("claim", s.claim_task_leased("open", "bob", 0, 1, 10)).await;
        drop_at_first_pause("renew", s.renew_lease("claimed", "ann", 1, 5, 100)).await;
        drop_at_first_pause("reclaim", s.reclaim_expired("claimed", "bob", 1, 50, 10)).await;
        drop_at_first_pause("finish", s.finish_task("claimed", "ann", 1, 5, "done")).await;
        drop_at_first_pause("release", s.release_task("claimed", "ann", 1, 5)).await;
        let fenced = note("b");
        drop_at_first_pause(
            "fenced note",
            s.insert_note_fenced(&fenced, "claimed", "ann", 1, 5),
        )
        .await;
        drop_at_first_pause("note on task", s.insert_note_on_task(&note("c"), "open", 1)).await;
        assert_eq!(s.snapshot().await.unwrap(), before);

        let other = Folder::new(&format!("restore-{mvcc}"));
        let empty = other.open(mvcc).await;
        empty.migrate().await.unwrap();
        drop_at_first_pause("restore", empty.restore(&before, 100)).await;
        let left = empty.snapshot().await.unwrap();
        assert!(left.tasks.is_empty() && left.notes.is_empty());
    }
}
