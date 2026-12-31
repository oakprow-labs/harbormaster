//! A program that fails, reopens and cancels tasks is killed with `kill -9` over and over.
//! Every reopen it was told is stored must be there with its record, and no record may be
//! there without its reopen; the same goes for a failed finish and its failure. `HM_CRASH_CYCLES` and `HM_CYCLE_MS` stretch this into a soak
//! run.

use crewlog::{Store, Task, TaskEnd, connect};

mod killed;

use killed::{Databases, URL};

/// The id of task number `n`, whose order as text is that of the numbers.
fn id(n: i64) -> String {
    format!("t{n:09}")
}

/// Task number `n` after `steps` writes: made, claimed, failed, reopened, cancelled and
/// reopened.
fn task(n: i64, steps: i64) -> Task {
    let mut t = Task::new(id(n), "x");
    t.created_at = Some(n);
    t.updated_at = Some(n);
    t.version = [0, 1, 1, 2, 3, 4][usize::try_from(steps - 1).unwrap()];
    t.state = ["open", "claimed", "failed", "open", "cancelled", "open"]
        [usize::try_from(steps - 1).unwrap()]
    .into();
    if steps == 2 || steps == 3 {
        t.owner = Some("ann".into());
    }
    if steps == 2 {
        t.lease_until = Some(n + 30);
    }
    t
}

/// The records of task number `n` after `steps` writes.
fn ends(n: i64, steps: i64) -> Vec<TaskEnd> {
    let mut failed = TaskEnd::new(id(n), 1, "failed");
    (failed.owner, failed.ended_at) = (Some("ann".into()), Some(n));
    let mut cancelled = TaskEnd::new(id(n), 3, "cancelled");
    cancelled.ended_at = Some(n);
    let mut ends = vec![failed, cancelled];
    ends.truncate(match steps {
        ..4 => 0,
        4 | 5 => 1,
        _ => 2,
    });
    ends
}

/// Not a test of its own but the program that is killed.
#[tokio::test]
async fn the_program_that_is_killed() {
    let Ok(url) = std::env::var(URL) else { return };
    let s = connect(&url).await.unwrap();
    // On Postgres this waits until the last write of the one before is over.
    s.hold().await.unwrap();
    let there = s.list_tasks(None).await.unwrap().len();
    for n in i64::try_from(there).unwrap().. {
        let task = id(n);
        s.insert_task(&task, "x", n).await.unwrap();
        assert!(s.claim_task_leased(&task, "ann", 0, n, 30).await.unwrap());
        assert!(s.finish_task(&task, "ann", 1, n, "failed").await.unwrap());
        assert!(s.reopen_task(&task, 1, n).await.unwrap());
        assert!(s.cancel_task(&task, 2, n).await.unwrap());
        assert!(s.reopen_task(&task, 3, n).await.unwrap());
        killed::say_stored(n);
    }
}

/// How many writes made `t`.
fn steps(t: &Task) -> i64 {
    match (t.version, t.state.as_str()) {
        (0, _) => 1,
        (1, "claimed") => 2,
        (1, _) => 3,
        (version, _) => version + 2,
    }
}

#[tokio::test]
async fn kill_9_loses_no_acknowledged_reopen_and_leaves_none_by_half() {
    for url in &Databases::new("reopen").await.urls {
        let s = connect(url).await.unwrap();
        s.migrate().await.unwrap();
        drop(s);
        // Tasks that an earlier kill left before their last step stay as they were.
        let mut seen: Vec<Task> = Vec::new();
        for cycle in 0..killed::cycles() {
            let told = killed::run_and_kill(url, cycle);
            let s = connect(url).await.unwrap();
            // Postgres may still be at the last write of the program that was killed.
            s.hold().await.unwrap();
            let board = s.snapshot().await.unwrap();
            let tasks = board.tasks;
            assert_eq!(tasks[..seen.len()], seen, "{url}");
            let mut expected = Vec::new();
            for (n, t) in (0i64..).zip(&tasks) {
                // A task that an earlier kill left has its records up to where it got.
                let new = n >= i64::try_from(seen.len()).unwrap();
                let steps = if new && n <= told { 6 } else { steps(t) };
                if new {
                    assert_eq!(*t, task(n, steps), "{url}: told {told}");
                }
                expected.extend(ends(n, steps));
            }
            assert_eq!(board.task_ends, expected, "{url}: told {told}");
            let failed = tasks.iter().filter(|t| steps(t) >= 3).map(|t| &t.id);
            let mut recorded: Vec<_> = board.failures.iter().map(|f| &f.task).collect();
            recorded.sort();
            assert_eq!(
                recorded,
                failed.collect::<Vec<_>>(),
                "{url}: told {told}, one failure for each failed finish"
            );
            let stored = i64::try_from(tasks.len()).unwrap() - 1;
            assert!(
                stored == told || stored == told + 1,
                "{url}: told {told}, stored {stored}"
            );
            seen = tasks;
        }
    }
}
