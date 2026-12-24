//! A program that assigns and claims one task is killed with `kill -9` over and over. What
//! it was told is stored must be there afterwards, and no change may be there by half.
//! `HM_CRASH_CYCLES` and `HM_CYCLE_MS` stretch this into a soak run, as they do for the
//! crash test of the server.

use crewlog::{Db, NewTask, Store, Task, connect};

mod killed;

use killed::{Databases, URL};

/// Of four versions, the second is a claim and the others are assignments. The first of
/// these comes after the claim, which ends at once.
fn is_claim(version: i64) -> bool {
    version % 4 == 1
}

/// Whom the task is for at `version`: anyone, a machine or a session.
fn assignee(version: i64) -> Option<String> {
    let since = version - i64::from(is_claim(version));
    match since % 3 {
        0 => None,
        1 => Some(format!("pc{since}")),
        _ => Some(format!("pc{since}/ann")),
    }
}

fn owner(version: i64) -> String {
    assignee(version).map_or("box".into(), |name| format!("{name}/tests"))
}

/// The whole task at `version`. Every change is made at the second of its version.
fn task(version: i64) -> Task {
    let mut t = Task::new("t", "x");
    t.version = version;
    t.assignee = assignee(version);
    t.created_by = Some("lead".into());
    t.created_at = Some(0);
    t.updated_at = Some(version);
    if is_claim(version) {
        t.state = "claimed".into();
        t.owner = Some(owner(version));
        t.lease_until = Some(version);
    }
    t
}

async fn stored(s: &Db) -> Task {
    s.get_task("t").await.unwrap().unwrap()
}

/// Not a test of its own but the program that is killed. It names every version that it was
/// told is stored.
#[tokio::test]
async fn the_program_that_is_killed() {
    let Ok(url) = std::env::var(URL) else { return };
    let s = connect(&url).await.unwrap();
    // On Postgres this waits until the last write of the one before is over.
    s.hold().await.unwrap();
    let mut version = stored(&s).await.version;
    loop {
        let next = version + 1;
        let done = if is_claim(next) {
            let owner = owner(next);
            s.claim_task_leased("t", &owner, version, next, 0).await
        } else {
            let to = assignee(next);
            s.assign_task("t", to.as_deref(), version, next).await
        };
        assert!(done.unwrap(), "from version {version}");
        version = next;
        killed::say_stored(version);
    }
}

#[tokio::test]
async fn kill_9_loses_no_acknowledged_assignment_and_leaves_none_by_half() {
    for url in &Databases::new("assign").await.urls {
        let s = connect(url).await.unwrap();
        s.migrate().await.unwrap();
        let new = NewTask::new("t", "x", "lead");
        s.create_task(&new, 0).await.unwrap();
        assert_eq!(stored(&s).await, task(0));
        drop(s);
        for cycle in 0..killed::cycles() {
            let told = killed::run_and_kill(url, cycle);
            let t = stored(&connect(url).await.unwrap()).await;
            assert!(
                t.version == told || t.version == told + 1,
                "{url}: told {told}, stored {}",
                t.version
            );
            assert_eq!(t, task(t.version), "{url}");
        }
    }
}
