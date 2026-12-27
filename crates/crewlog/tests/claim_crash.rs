//! A program that works through a chain of tasks is killed with `kill -9` over and over. No
//! task may have begun before the one it waits for was done, and every one that the program was
//! told is done must be. `HM_CRASH_CYCLES` and `HM_CYCLE_MS` stretch this into a soak run.

use crewlog::{Db, Error, NewTask, Snapshot, Store, connect};

mod killed;

use killed::{Databases, URL};

/// The id of task number `n`, whose order as text is that of the numbers.
fn id(n: i64) -> String {
    format!("t{n:09}")
}

/// Makes task `n`, which waits for the one before it. It may be there already.
async fn make(s: &Db, n: i64) {
    let mut new = NewTask::new(id(n), "x", "lead");
    if n > 0 {
        new.blocked_by.push(id(n - 1));
    }
    s.create_task(&new, 0).await.unwrap();
}

/// Not a test of its own but the program that is killed. It names every task that it was told is
/// done. A claim or takeover at version `v` is made at second `100 * v` and ends 100 later.
#[tokio::test]
async fn the_program_that_is_killed() {
    let Ok(url) = std::env::var(URL) else { return };
    let s = connect(&url).await.unwrap();
    // On Postgres this waits until the last write of the one before is over.
    s.hold().await.unwrap();
    let done = s.list_tasks(Some("done")).await.unwrap().len();
    for n in i64::try_from(done).unwrap().. {
        make(&s, n + 1).await;
        let early = s.claim_task_leased(&id(n + 1), "ann", 0, 0, 100).await;
        assert!(
            matches!(&early, Err(Error::Refused { code, .. }) if code == "waiting"),
            "{early:?}"
        );
        let t = s.get_task(&id(n)).await.unwrap().unwrap();
        let (v, now) = (t.version, 100 * t.version);
        let taken = match t.state.as_str() {
            "open" => s.claim_task_leased(&t.id, "ann", v, now, 100).await,
            _ => s.reclaim_expired(&t.id, "ann", v, now, 100).await,
        };
        assert!(taken.unwrap(), "{t:?}");
        let finished = s.finish_task(&t.id, "ann", v + 1, now, "done").await;
        assert!(finished.unwrap(), "{t:?}");
        killed::say_stored(n);
    }
}

/// How many tasks are done. The one after them may have begun and no other.
fn done_in_order(board: &Snapshot, url: &str) -> i64 {
    let states: Vec<_> = board.tasks.iter().map(|t| t.state.as_str()).collect();
    let done = states.iter().take_while(|s| **s == "done").count();
    let after = &states[done..];
    assert!(
        matches!(after, ["open" | "claimed"] | ["open" | "claimed", "open"]),
        "{url}: after {done} that are done come {after:?}"
    );
    i64::try_from(done).unwrap()
}

#[tokio::test]
async fn kill_9_never_lets_a_task_begin_before_its_blocker_is_done() {
    for url in &Databases::new("claim").await.urls {
        let s = connect(url).await.unwrap();
        s.migrate().await.unwrap();
        make(&s, 0).await;
        drop(s);
        for cycle in 0..killed::cycles() {
            let told = killed::run_and_kill(url, cycle) + 1;
            let board = connect(url).await.unwrap().snapshot().await.unwrap();
            let done = done_in_order(&board, url);
            assert!(
                done == told || done == told + 1,
                "{url}: told {told}, stored {done}"
            );
        }
    }
}
