//! A program that makes tasks with links is killed with `kill -9` over and over. A task must
//! be there with all of its links or not at all, and every one that the program was told is
//! stored must be there. `HM_CRASH_CYCLES` and `HM_CYCLE_MS` stretch this into a soak run.

use crewlog::{Link, NewTask, Snapshot, Store, connect};

mod killed;

use killed::{Databases, URL};

const BLOCKERS: [&str; 5] = ["b0", "b1", "b2", "b3", "b4"];

/// The id of task number `n`, whose order as text is that of the numbers.
fn id(n: i64) -> String {
    format!("t{n:09}")
}

/// Not a test of its own but the program that is killed.
#[tokio::test]
async fn the_program_that_is_killed() {
    let Ok(url) = std::env::var(URL) else { return };
    let s = connect(&url).await.unwrap();
    // On Postgres this waits until the last write of the one before is over.
    s.hold().await.unwrap();
    let there = s.list_tasks(None).await.unwrap().len() - BLOCKERS.len();
    for n in i64::try_from(there).unwrap().. {
        let mut new = NewTask::new(id(n), "x", "lead");
        new.blocked_by = BLOCKERS.map(str::to_owned).to_vec();
        assert!(s.create_task(&new, n).await.unwrap().created);
        killed::say_stored(n);
    }
}

/// The number of tasks that the program made, each with its links and none but these.
fn whole_tasks(board: &Snapshot, url: &str) -> i64 {
    let made = i64::try_from(board.tasks.len() - BLOCKERS.len()).unwrap();
    let ids: Vec<_> = board.tasks.iter().map(|t| t.id.clone()).collect();
    let mut wanted: Vec<_> = BLOCKERS.map(str::to_owned).to_vec();
    wanted.extend((0..made).map(id));
    assert_eq!(ids, wanted, "{url}");
    let links = (0..made).flat_map(|n| BLOCKERS.map(|b| Link::new(id(n), b)));
    assert!(links.eq(board.links.iter().cloned()), "{url}: {made} tasks");
    made
}

#[tokio::test]
async fn kill_9_during_a_creation_never_leaves_a_task_without_its_links() {
    for url in &Databases::new("links").await.urls {
        let s = connect(url).await.unwrap();
        s.migrate().await.unwrap();
        for id in BLOCKERS {
            s.insert_task(id, "x", 0).await.unwrap();
        }
        drop(s);
        for cycle in 0..killed::cycles() {
            let told = killed::run_and_kill(url, cycle) + 1;
            let board = connect(url).await.unwrap().snapshot().await.unwrap();
            let made = whole_tasks(&board, url);
            assert!(
                made == told || made == told + 1,
                "{url}: told {told}, stored {made}"
            );
        }
    }
}
