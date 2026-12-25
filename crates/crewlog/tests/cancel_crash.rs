//! A program that claims tasks and cancels them once the claim has ended is killed with
//! `kill -9` over and over. Every cancellation it was told is stored must be there, and none
//! may be there by half. `HM_CRASH_CYCLES` and `HM_CYCLE_MS` stretch this into a soak run.

use crewlog::{Store, Task, connect};

mod killed;

use killed::{Databases, URL};

/// The id of task number `n`, whose order as text is that of the numbers.
fn id(n: i64) -> String {
    format!("t{n:09}")
}

/// Task number `n` after `steps` writes: made, claimed by a claim that ends at once, and
/// cancelled.
fn task(n: i64, steps: i64) -> Task {
    let mut t = Task::new(id(n), "x");
    t.created_at = Some(n);
    t.updated_at = Some(n);
    t.version = steps - 1;
    if steps == 2 {
        t.state = "claimed".into();
        t.owner = Some("ann".into());
        t.lease_until = Some(n);
    }
    if steps == 3 {
        t.state = "cancelled".into();
    }
    t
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
        s.insert_task(&id(n), "x", n).await.unwrap();
        assert!(s.claim_task_leased(&id(n), "ann", 0, n, 0).await.unwrap());
        assert!(s.cancel_task(&id(n), 1, n).await.unwrap());
        killed::say_stored(n);
    }
}

#[tokio::test]
async fn kill_9_loses_no_acknowledged_cancellation_and_leaves_none_by_half() {
    for url in &Databases::new("cancel").await.urls {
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
            let tasks = s.list_tasks(None).await.unwrap();
            assert_eq!(tasks[..seen.len()], seen, "{url}");
            for (n, t) in (0i64..).zip(&tasks).skip(seen.len()) {
                let steps = if n <= told { 3 } else { t.version + 1 };
                assert_eq!(*t, task(n, steps), "{url}: told {told}");
            }
            let stored = i64::try_from(tasks.len()).unwrap() - 1;
            assert!(
                stored == told || stored == told + 1,
                "{url}: told {told}, stored {stored}"
            );
            seen = tasks;
        }
    }
}
