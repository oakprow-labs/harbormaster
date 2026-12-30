//! A write, a read by id and a checkpoint give way before they begin, so a loop of them
//! holds up no other task (ADR 0089). The databases are Turso's: Postgres works over the
//! network.

use std::future::Future;
use std::path::PathBuf;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

use crewlog::{Error, Failure, FailureEvent, Lesson, NewTask, Note, Store, TursoStore};
use tokio::runtime::{Builder, Runtime};

/// A loop stops by itself after this long, so that a timer that it holds up fires in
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

/// What a task does again and again, without a pause of its own.
#[derive(Clone, Copy, Debug)]
enum Repeat {
    Write,
    GetTask,
    GetNote,
    Checkpoint,
}

const READS: [Repeat; 3] = [Repeat::GetTask, Repeat::GetNote, Repeat::Checkpoint];

impl Repeat {
    async fn once(self, store: &TursoStore, turn: u32) {
        match self {
            Repeat::Write => {
                let note = note(format!("n{turn}"));
                store.insert_note(&note, 0).await.unwrap();
            }
            Repeat::GetTask => drop(store.get_task("t").await.unwrap()),
            Repeat::GetNote => drop(store.get_note("n").await.unwrap()),
            Repeat::Checkpoint => store.checkpoint().await.unwrap(),
        }
    }
}

/// Repeats `what` in one task, without a pause but for one of 5 ms after `pause_after`
/// turns, while another task waits for a timer again and again.
async fn timer_beside(store: TursoStore, what: Repeat, pause_after: Option<u32>) {
    let store = Arc::new(store);
    let stop = Arc::new(AtomicBool::new(false));
    let since = Instant::now();
    let looping = tokio::spawn({
        let (store, stop) = (Arc::clone(&store), Arc::clone(&stop));
        async move {
            let mut turns = 0;
            while !stop.load(Ordering::Relaxed) && since.elapsed() < LIMIT {
                what.once(&store, turns).await;
                turns += 1;
                if pause_after == Some(turns) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
            turns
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
    assert!(looping.await.unwrap() > 0);
    assert!(
        waited < LIMIT,
        "the timer waited for the loop of {what:?}: {waited:?}"
    );
}

fn run(runtime: &mut Builder, test: impl Future<Output = ()>) {
    let runtime: Runtime = runtime.enable_all().build().unwrap();
    runtime.block_on(test);
}

fn on_one_thread(what: Repeat) {
    for mvcc in [false, true] {
        run(&mut Builder::new_current_thread(), async {
            let folder = Folder::new(&format!("one-{what:?}-{mvcc}"));
            let store = folder.open(mvcc).await;
            store.migrate().await.unwrap();
            timer_beside(store, what, None).await;
        });
    }
}

/// A loop only holds the timers up if it is the worker that watches them that it stays
/// on. A pause lets it get there, which does not happen every time, so this is run again
/// and again.
fn on_two_threads(what: Repeat) {
    for mvcc in [false, true] {
        for round in 0..10 {
            run(Builder::new_multi_thread().worker_threads(2), async {
                let folder = Folder::new(&format!("two-{what:?}-{mvcc}-{round}"));
                let store = folder.open(mvcc).await;
                store.migrate().await.unwrap();
                timer_beside(store, what, Some(3)).await;
            });
        }
    }
}

#[test]
fn a_loop_of_writes_does_not_stop_a_timer_on_one_thread() {
    on_one_thread(Repeat::Write);
}

#[test]
fn a_loop_of_writes_does_not_stop_a_timer_on_two_threads() {
    on_two_threads(Repeat::Write);
}

#[test]
fn a_loop_of_reads_by_id_or_checkpoints_does_not_stop_a_timer_on_one_thread() {
    READS.into_iter().for_each(on_one_thread);
}

#[test]
fn a_loop_of_reads_by_id_or_checkpoints_does_not_stop_a_timer_on_two_threads() {
    READS.into_iter().for_each(on_two_threads);
}

async fn poll_once<F: Future>(f: &mut Pin<&mut F>) -> Poll<F::Output> {
    std::future::poll_fn(|cx| Poll::Ready(f.as_mut().poll(cx))).await
}

/// Polls `call` once, which must leave it waiting, and drops it.
async fn drop_at_first_pause<F: Future>(name: &str, call: F) {
    let polled = poll_once(&mut pin!(call)).await;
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
        for id in ["open", "claimed", "failed"] {
            s.insert_task(id, "work", 0).await.unwrap();
        }
        assert!(
            s.claim_task_leased("claimed", "ann", 0, 0, 10)
                .await
                .unwrap()
        );
        assert!(
            s.claim_task_leased("failed", "ann", 0, 0, 10)
                .await
                .unwrap()
        );
        assert!(
            s.finish_task("failed", "ann", 1, 1, "failed")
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
        drop_at_first_pause("reopen", s.reopen_task("failed", 2, 5)).await;
        assert_eq!(s.snapshot().await.unwrap(), before);

        let other = Folder::new(&format!("restore-{mvcc}"));
        let empty = other.open(mvcc).await;
        empty.migrate().await.unwrap();
        drop_at_first_pause("restore", empty.restore(&before, 100)).await;
        let left = empty.snapshot().await.unwrap();
        assert!(left.tasks.is_empty() && left.notes.is_empty());
    }
}

/// A caller that drops a write which is still waiting, as a timeout does, must be able to
/// take it that nothing was stored. So a write never gives way after its commit.
#[tokio::test]
async fn a_note_is_stored_exactly_when_its_write_has_returned() {
    for mvcc in [false, true] {
        let folder = Folder::new(&format!("commit-{mvcc}"));
        let s = folder.open(mvcc).await;
        s.migrate().await.unwrap();
        let mut ends = Vec::new();
        for polls in 1..=4 {
            let note = note(format!("n{polls}"));
            let returned = {
                let mut write = pin!(s.insert_note(&note, 0));
                let mut returned = false;
                for _ in 0..polls {
                    if let Poll::Ready(out) = poll_once(&mut write).await {
                        out.unwrap();
                        returned = true;
                        break;
                    }
                }
                returned
            };
            let stored = s.get_note(&note.id).await.unwrap().is_some();
            assert_eq!(stored, returned, "mvcc {mvcc}, {polls} polls");
            ends.push(returned);
        }
        assert!(ends.contains(&false) && ends.contains(&true), "{ends:?}");
    }
}

/// How often `call` is left waiting before it returns.
async fn pauses<F: Future>(call: F) -> (u32, F::Output) {
    let mut call = pin!(call);
    let mut pauses = 0;
    let out = std::future::poll_fn(|cx| {
        let poll = call.as_mut().poll(cx);
        pauses += u32::from(poll.is_pending());
        poll
    })
    .await;
    (pauses, out)
}

/// Some writes that change nothing read by id to see why. They have given way already.
#[tokio::test]
async fn a_write_that_reads_by_id_gives_way_only_once() {
    for mvcc in [false, true] {
        let folder = Folder::new(&format!("once-{mvcc}"));
        let s = folder.open(mvcc).await;
        s.migrate().await.unwrap();
        let new = NewTask::new("t", "work", "ann");
        s.create_task(&new, 0).await.unwrap();
        s.insert_note(&note("a"), 0).await.unwrap();

        let (again, out) = pauses(s.create_task(&new, 0)).await;
        assert!(!out.unwrap().created);
        assert_eq!(again, 1, "create_task");
        let (again, out) = pauses(s.insert_note_on_task(&note("a"), "t", 0)).await;
        out.unwrap();
        assert_eq!(again, 1, "insert_note_on_task");
        let stored = note("a");
        let (again, out) = pauses(s.insert_note_fenced(&stored, "t", "ann", 0, 0)).await;
        assert!(out.unwrap());
        assert_eq!(again, 1, "insert_note_fenced");
    }
}

/// A claim or takeover that wins nothing reads the task by id to see why. The tasks have
/// no repo, so that no limit is read as well.
#[tokio::test]
async fn a_lost_claim_or_takeover_gives_way_only_once() {
    for mvcc in [false, true] {
        let folder = Folder::new(&format!("lost-{mvcc}"));
        let s = folder.open(mvcc).await;
        s.migrate().await.unwrap();
        for id in ["open", "lapsed"] {
            let mut new = NewTask::new(id, "work", "ann");
            new.assignee = Some("ann".into());
            s.create_task(&new, 0).await.unwrap();
        }
        assert!(
            s.claim_task_leased("lapsed", "ann", 0, 0, 10)
                .await
                .unwrap()
        );

        let (again, out) = pauses(s.claim_task_leased("open", "ann", 9, 50, 10)).await;
        assert!(!out.unwrap());
        assert_eq!(again, 1, "claim at an old version");
        let (again, out) = pauses(s.claim_task_leased("open", "bob", 0, 50, 10)).await;
        assert!(not_for_you(out), "claim that is not for the caller");
        assert_eq!(again, 1, "claim that is not for the caller");
        let (again, out) = pauses(s.reclaim_expired("lapsed", "ann", 9, 50, 10)).await;
        assert!(!out.unwrap());
        assert_eq!(again, 1, "takeover at an old version");
        let (again, out) = pauses(s.reclaim_expired("lapsed", "bob", 1, 50, 10)).await;
        assert!(not_for_you(out), "takeover that is not for the caller");
        assert_eq!(again, 1, "takeover that is not for the caller");
    }
}

fn not_for_you(out: Result<bool, Error>) -> bool {
    matches!(out, Err(Error::Refused { code, .. }) if code == "not_for_you")
}

#[tokio::test]
async fn a_write_of_links_that_is_dropped_at_its_first_pause_stores_nothing() {
    for mvcc in [false, true] {
        let folder = Folder::new(&format!("drop-links-{mvcc}"));
        let s = folder.open(mvcc).await;
        s.migrate().await.unwrap();
        s.insert_task("a", "work", 0).await.unwrap();
        let mut new = NewTask::new("linked", "work", "ann");
        new.blocked_by = vec!["a".into()];
        assert!(s.create_task(&new, 0).await.unwrap().created);
        let before = s.snapshot().await.unwrap();
        new.id = "new".into();

        drop_at_first_pause("create_task", s.create_task(&new, 1)).await;
        drop_at_first_pause("remove_blocker", s.remove_blocker("linked", "a")).await;
        assert_eq!(s.snapshot().await.unwrap(), before);
    }
}

/// Failure memory follows the same rule: its reads by key give way first, and a write of it
/// that reads by key to see why it changed nothing does not give way again.
#[tokio::test]
async fn the_reads_by_id_of_failure_memory_give_way_and_its_writes_only_once() {
    for mvcc in [false, true] {
        let folder = Folder::new(&format!("failures-{mvcc}"));
        let s = folder.open(mvcc).await;
        s.migrate().await.unwrap();
        s.insert_task("t", "work", 0).await.unwrap();
        let failure = Failure::new("f", "t", 1, "k", "ann", 1, "x");
        let event = FailureEvent::new("e", "f", 1, "solved", "ann", "");
        let lesson = Lesson::new("l", "f", "web", vec![], "text");
        s.insert_failure(&failure).await.unwrap();
        s.insert_failure_event(&event).await.unwrap();
        s.insert_lesson(&lesson).await.unwrap();

        drop_at_first_pause("get_failure", s.get_failure("f")).await;
        drop_at_first_pause("get_lesson", s.get_lesson("l")).await;

        let (again, out) = pauses(s.insert_failure(&failure)).await;
        out.unwrap();
        assert_eq!(again, 1, "insert_failure");
        let lost = Failure::new("g", "gone", 1, "k", "ann", 1, "x");
        let (again, out) = pauses(s.insert_failure(&lost)).await;
        assert!(out.is_err());
        assert_eq!(again, 1, "insert_failure without its task");
        let (again, out) = pauses(s.insert_failure_event(&event)).await;
        out.unwrap();
        assert_eq!(again, 1, "insert_failure_event");
        let (again, out) = pauses(s.insert_lesson(&lesson)).await;
        out.unwrap();
        assert_eq!(again, 1, "insert_lesson");
    }
}
