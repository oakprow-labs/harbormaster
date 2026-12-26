//! A program that assigns and claims one task is killed with `kill -9` over and over. What
//! it was told is stored must be there afterwards, and no change may be there by half.
//! `HM_CRASH_CYCLES` and `HM_CYCLE_MS` stretch this into a soak run, as they do for the
//! crash test of the server.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use crewlog::{Db, NewTask, PgStore, Store, Task, connect};

/// The database that the killed program works on.
const URL: &str = "CREWLOG_CRASH_TEST_URL";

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
    let mut out = std::io::stdout();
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
        out.write_all(format!("\nstored {version}\n").as_bytes())
            .unwrap();
    }
}

/// Starts the program, kills it and gives the last version it named.
fn run_and_kill(url: &str, cycle: u32, run: Duration) -> i64 {
    let mut program = Command::new(std::env::current_exe().unwrap())
        .args(["the_program_that_is_killed", "--exact", "--nocapture"])
        .env(URL, url)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = BufReader::new(program.stdout.take().unwrap()).lines();
    let (send, told) = channel::<i64>();
    let reader = std::thread::spawn(move || {
        for line in lines.map_while(Result::ok) {
            if let Some(version) = line.strip_prefix("stored ") {
                send.send(version.parse().unwrap()).unwrap();
            }
        }
    });
    let next = |told: &Receiver<i64>| told.recv().expect("the program must run until the kill");
    next(&told);
    std::thread::sleep(run);
    told.try_iter().for_each(drop);
    next(&told);
    let since = Instant::now();
    let last = next(&told);
    // The kills hit different moments of a write, however long one takes here.
    std::thread::sleep(since.elapsed() * (cycle % 5) / 4);
    program.kill().unwrap();
    program.wait().unwrap();
    reader.join().unwrap();
    told.try_iter().last().unwrap_or(last)
}

fn setting(name: &str, default: u32) -> u32 {
    let set = std::env::var(name).ok();
    set.and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// The URL of a schema of its own, with the skip rule of `pg_store.rs`.
async fn postgres() -> Option<String> {
    let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping Postgres: HARBORMASTER_TEST_PG_URL is not set");
        return None;
    };
    let schema = format!("assign_crash_{}", std::process::id());
    PgStore::open_in_schema(&url, &schema).await.unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    Some(format!("{url}{sep}options=-csearch_path%3D{schema}"))
}

#[tokio::test]
async fn kill_9_loses_no_acknowledged_assignment_and_leaves_none_by_half() {
    let dir = std::env::temp_dir().join(format!("crewlog-assign-crash-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = |name: &str| format!("turso://{}", dir.join(name).display());
    let mut urls = vec![file("plain.db"), file("mvcc.db?mvcc")];
    urls.extend(postgres().await);
    let run = Duration::from_millis(setting("HM_CYCLE_MS", 100).into());

    for url in urls {
        let s = connect(&url).await.unwrap();
        s.migrate().await.unwrap();
        let new = NewTask::new("t", "x", "lead");
        s.create_task(&new, 0).await.unwrap();
        assert_eq!(stored(&s).await, task(0));
        drop(s);
        for cycle in 0..setting("HM_CRASH_CYCLES", 5) {
            let told = run_and_kill(&url, cycle, run);
            let t = stored(&connect(&url).await.unwrap()).await;
            assert!(
                t.version == told || t.version == told + 1,
                "{url}: told {told}, stored {}",
                t.version
            );
            assert_eq!(t, task(t.version), "{url}");
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
