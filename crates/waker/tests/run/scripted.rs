//! A server that answers as a test wants, for what a real one cannot be made to do.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use harbormaster_waker::rules::SWITCH_TASK;
use harbormaster_waker::run::End;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::place::{Folder, Waker, config, shell, until};

/// A `get_task` for any task but the switch.
const THE_TASK: &str = "get_task of a task";

/// When each request came.
pub type Counts = Arc<Mutex<BTreeMap<String, Vec<Instant>>>>;

/// A server whose answers are what `answer` gives for a request and its number, from 1.
pub async fn server(answer: fn(&str, usize) -> Value) -> (SocketAddr, Counts) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let counts = Counts::default();
    let all = Arc::clone(&counts);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve(stream, answer, Arc::clone(&all)));
        }
    });
    (addr, counts)
}

async fn serve(stream: TcpStream, answer: fn(&str, usize) -> Value, counts: Counts) {
    let (from, mut to) = stream.into_split();
    let mut lines = BufReader::new(from).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let request: Value = serde_json::from_str(&line).unwrap();
        let mut op = request["op"].as_str().unwrap().to_owned();
        if op == "get_task" && request["id"] != SWITCH_TASK {
            op = THE_TASK.into();
        }
        let number = {
            let mut counts = counts.lock().unwrap();
            if op == "list_tasks" {
                let state = request["state"].as_str().unwrap_or_default();
                let one = format!("{op} {state}");
                counts.entry(one).or_default().push(Instant::now());
            }
            let times = counts.entry(op.clone()).or_default();
            times.push(Instant::now());
            times.len()
        };
        let reply = format!("{}\n", answer(&op, number));
        if to.write_all(reply.as_bytes()).await.is_err() {
            return;
        }
    }
}

pub fn count(counts: &Counts, op: &str) -> usize {
    counts.lock().unwrap().get(op).map_or(0, Vec::len)
}

/// The time from the first request of this kind to the one with this number.
async fn time_until(counts: &Counts, op: &str, number: usize) -> Duration {
    until("more requests", || count(counts, op) >= number).await;
    let counts = counts.lock().unwrap();
    counts[op][number - 1] - counts[op][0]
}

pub fn switch(state: &str) -> Value {
    json!({"task": {"id": SWITCH_TASK, "title": "T", "state": state, "version": 0}})
}

/// One open task for pc/alice, and no notes.
fn one_task(op: &str) -> Value {
    match op {
        "get_task" => switch("open"),
        "list_tasks" => json!({"tasks": [open_task()]}),
        THE_TASK => json!({"task": open_task()}),
        _ => json!({"notes": []}),
    }
}

fn open_task() -> Value {
    json!({"id": "t1", "title": "T", "state": "open", "version": 0, "assignee": "pc/alice"})
}

/// `t1`, claimed by pc/alice until `ends`.
fn claimed_task(ends: i64) -> Value {
    json!({"id": "t1", "title": "T", "state": "claimed", "version": 1, "owner": "pc/alice",
        "assignee": "pc/alice", "lease_until": ends})
}

/// A board with that one task, from a server whose clock says `time`.
fn one_claim(op: &str, ends: i64, time: i64) -> Value {
    match op {
        "get_task" => switch("open"),
        "list_tasks" => json!({"tasks": [claimed_task(ends)], "time": time}),
        THE_TASK => json!({"task": claimed_task(ends)}),
        _ => json!({"notes": []}),
    }
}

/// Long past by the clock of this machine, and live by the server's.
#[tokio::test]
async fn a_claim_that_is_live_by_the_servers_clock_starts_nobody() {
    let (addr, counts) = server(|op, _| one_claim(op, 1500, 1000)).await;
    let (state, work) = (Folder::new(), Folder::new());
    let config = config(&shell("pc/alice", &work, "touch started"));
    let waker = Waker::start(addr, config, &state);
    until("more looks", || count(&counts, "search_notes_pattern") >= 3).await;
    waker.quit().await.unwrap();
    assert!(work.names("").is_empty() && state.names("output-").is_empty());
}

/// Far ahead by the clock of this machine, and ended by the server's.
#[tokio::test]
async fn a_claim_that_has_ended_by_the_servers_clock_starts_one_agent() {
    let (addr, counts) = server(|op, _| one_claim(op, 3_999_999_000, 4_000_000_000)).await;
    let (state, work) = (Folder::new(), Folder::new());
    let text = shell("pc/alice", &work, "touch started") + "starts-per-task = 1\n";
    let waker = Waker::start(addr, config(&text), &state);
    waker.says("the run is over").await;
    let looks = count(&counts, "search_notes_pattern");
    until("more looks", || {
        count(&counts, "search_notes_pattern") >= looks + 3
    })
    .await;
    assert_eq!(waker.said().matches("started for").count(), 1);
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn nobody_is_started_if_the_task_cannot_be_read_right_before() {
    let (addr, counts) = server(|op, _| match op {
        THE_TASK => json!({"error": "no"}),
        _ => one_task(op),
    })
    .await;
    let (state, work) = (Folder::new(), Folder::new());
    let config = config(&shell("pc/alice", &work, "touch started"));
    let waker = Waker::start(addr, config, &state);
    waker.says("cannot read the board").await;
    until("more looks", || count(&counts, THE_TASK) >= 3).await;
    waker.quit().await.unwrap();
    assert!(work.names("").is_empty() && state.names("output-").is_empty());
}

#[tokio::test]
async fn nobody_is_started_if_the_task_is_gone_right_before() {
    let (addr, counts) = server(|op, _| match op {
        THE_TASK => json!({"task": null}),
        _ => one_task(op),
    })
    .await;
    let (state, work) = (Folder::new(), Folder::new());
    let config = config(&shell("pc/alice", &work, "touch started"));
    let waker = Waker::start(addr, config, &state);
    until("more looks", || count(&counts, THE_TASK) >= 3).await;
    waker.quit().await.unwrap();
    assert!(work.names("").is_empty() && state.names("output-").is_empty());
}

/// A claim made between the two lists is then in neither of them.
#[tokio::test]
async fn the_claimed_tasks_are_asked_for_before_the_open_ones() {
    let (addr, counts) = server(|op, _| match op {
        "list_tasks" => json!({"tasks": []}),
        _ => one_task(op),
    })
    .await;
    let (state, work) = (Folder::new(), Folder::new());
    let config = config(&shell("pc/alice", &work, "touch started"));
    let waker = Waker::start(addr, config, &state);
    until("a look", || count(&counts, "search_notes_pattern") >= 1).await;
    waker.quit().await.unwrap();
    let counts = counts.lock().unwrap();
    assert!(counts["list_tasks claimed"][0] < counts["list_tasks open"][0]);
}

/// The first look for a session ends early, as its task is not as it was. A ping that comes
/// after that look is a new one.
#[tokio::test]
async fn a_ping_that_comes_after_a_first_look_that_ended_early_starts_its_session() {
    let (addr, _) = server(|op, number| match (op, number) {
        ("search_notes_pattern", 1) => json!({"notes": []}),
        ("search_notes_pattern", _) => json!({"notes": [
            {"id": "n1", "ts": 1, "author": "pc/eve", "kind": "handoff",
                "body": "@pc/alice look", "received_at": 2_000_000_000}]}),
        (THE_TASK, 1) => json!({"task": null}),
        _ => one_task(op),
    })
    .await;
    let (state, work) = (Folder::new(), Folder::new());
    let script = "echo $HARBORMASTER_WAKER_PINGS >> pings";
    let text = shell("pc/alice", &work, script) + "starts-per-task = 1\n";
    let waker = Waker::start(addr, config(&text), &state);
    until("a run", || work.lines("pings") >= 1).await;
    waker.quit().await.unwrap();
    assert_eq!(work.read("pings").lines().next(), Some("1"));
}

#[tokio::test]
async fn the_switch_is_read_again_right_before_a_start() {
    // On at the look, off when it comes to the start.
    let (addr, counts) = server(|op, number| match (op, number) {
        ("get_task", 2) => switch("cancelled"),
        _ => one_task(op),
    })
    .await;
    let (state, work) = (Folder::new(), Folder::new());
    let config = config(&shell("pc/alice", &work, "touch started"));
    let ended = Waker::start(addr, config, &state).end().await;
    assert!(matches!(ended, Ok(End::Switch)), "{ended:?}");
    assert_eq!(count(&counts, "get_task"), 2);
    assert!(work.names("").is_empty() && state.names("output-").is_empty());
}

/// The first read is part of the look, the next one comes right before the start.
#[tokio::test]
async fn nobody_is_started_if_the_switch_cannot_be_read_right_before() {
    let (addr, counts) = server(|op, number| match (op, number) {
        ("get_task", 2..) => json!({"error": "no"}),
        _ => one_task(op),
    })
    .await;
    let (state, work) = (Folder::new(), Folder::new());
    let config = config(&shell("pc/alice", &work, "touch started"));
    let waker = Waker::start(addr, config, &state);
    waker.says("cannot read the board").await;
    until("more looks", || count(&counts, "get_task") >= 4).await;
    waker.quit().await.unwrap();
    // One look asks for the open tasks and for the claimed ones.
    assert_eq!(count(&counts, "list_tasks"), 2);
    assert!(work.names("").is_empty() && state.names("output-").is_empty());
}

#[tokio::test]
async fn nobody_is_started_while_any_part_of_the_board_cannot_be_read() {
    for part in ["get_task", "list_tasks", "search_notes_pattern"] {
        let answer: fn(&str, usize) -> Value = match part {
            "get_task" => |op, number| match (op, number) {
                ("get_task", ..3) => json!({"error": "no \u{202e}"}),
                _ => one_task(op),
            },
            "list_tasks" => |op, number| match (op, number) {
                ("list_tasks", ..3) => json!({"error": "no \u{202e}"}),
                _ => one_task(op),
            },
            _ => |op, number| match (op, number) {
                ("search_notes_pattern", ..3) => json!({"error": "no \u{202e}"}),
                _ => one_task(op),
            },
        };
        let (addr, _) = server(answer).await;
        let (state, work) = (Folder::new(), Folder::new());
        let config = config(&shell("pc/alice", &work, "touch started"));
        let waker = Waker::start(addr, config, &state);
        waker.says("the run is over").await;
        waker.says("reads the board again").await;
        let said = waker.said();
        assert_eq!(said.matches("cannot read the board").count(), 1, "{said}");
        assert!(said.starts_with("cannot read the board"), "{said}");
        assert!(!said.contains('\u{202e}'), "{said:?}");
        waker.quit().await.unwrap();
    }
}

/// Counting reads every note on the server.
#[tokio::test]
async fn a_task_with_too_many_pings_is_counted_once() {
    let note = |id: usize| {
        json!({"id": format!("n{id}"), "ts": 1, "author": "pc/eve", "kind": "handoff",
            "body": format!("@pc/alice {id}"), "task": "t1", "received_at": 2_000_000_000 + id})
    };
    static NOTES: std::sync::OnceLock<Vec<Value>> = std::sync::OnceLock::new();
    NOTES.get_or_init(|| (0..11).map(note).collect());
    let (addr, counts) = server(|op, number| match (op, number) {
        ("get_task", _) => switch("open"),
        ("list_tasks", _) => json!({"tasks": []}),
        // The first look takes what is there as handled.
        ("search_notes_pattern", 1) => json!({"notes": []}),
        _ => json!({"notes": NOTES.get()}),
    })
    .await;
    let (state, work) = (Folder::new(), Folder::new());
    let config = config(&shell("pc/alice", &work, "touch started"));
    let waker = Waker::start(addr, config, &state);
    waker.says("too many pings on task \"t1\"").await;
    let looks = count(&counts, "search_notes_pattern");
    until("more looks", || {
        count(&counts, "search_notes_pattern") >= looks + 3
    })
    .await;
    assert_eq!(count(&counts, "list_notes"), 1);
    assert_eq!(waker.said().matches("too many pings").count(), 1);
    assert!(work.names("").is_empty());
    waker.quit().await.unwrap();
}

/// A loaded machine can only make these waits longer.
#[tokio::test]
async fn a_slow_look_is_followed_by_a_long_wait() {
    const SLOW: Duration = Duration::from_millis(200);
    let (addr, counts) = server(|op, _| {
        if op == "list_tasks" {
            std::thread::sleep(SLOW);
            return json!({"tasks": []});
        }
        one_task(op)
    })
    .await;
    let (state, work) = (Folder::new(), Folder::new());
    let config = config(&shell("pc/alice", &work, "touch started"));
    let waker = Waker::start(addr, config, &state);
    // A look asks twice, so it takes twice as long, and the next one begins with the third.
    let time = time_until(&counts, "list_tasks", 3).await;
    assert!(time >= 20 * SLOW, "{time:?}");
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn looks_that_fail_come_less_and_less_often() {
    let (addr, counts) = server(|_, _| json!({"error": "no"})).await;
    let (state, work) = (Folder::new(), Folder::new());
    let mut config = config(&shell("pc/alice", &work, "touch started"));
    config.poll = Duration::from_millis(100);
    let waker = Waker::start(addr, config, &state);
    let time = time_until(&counts, "get_task", 4).await;
    assert!(time >= Duration::from_millis(200 + 400 + 800), "{time:?}");
    waker.quit().await.unwrap();
}

/// A server up to `0.2.0-alpha.3` gives no time, and this machine's clock is not asked.
#[tokio::test]
async fn an_ended_claim_of_a_server_that_gives_no_time_starts_nobody() {
    let (addr, counts) = server(|op, _| match op {
        "get_task" => switch("open"),
        "list_tasks" => json!({"tasks": [
            {"id": "t1", "title": "T", "state": "claimed", "version": 1, "owner": "pc/alice",
                "assignee": "pc/alice", "lease_until": 1000}]}),
        _ => json!({"notes": []}),
    })
    .await;
    let (state, work) = (Folder::new(), Folder::new());
    let config = config(&shell("pc/alice", &work, "touch started"));
    let waker = Waker::start(addr, config, &state);
    until("more looks", || count(&counts, "search_notes_pattern") >= 3).await;
    waker.quit().await.unwrap();
    assert!(work.names("").is_empty() && state.names("output-").is_empty());
}

/// A renewal that the server wrote late changes the end of the claim and nothing else.
#[tokio::test]
async fn nobody_is_started_if_the_claim_was_renewed_since_the_look() {
    let (addr, counts) = server(|op, _| match op {
        THE_TASK => json!({"task": claimed_task(9000)}),
        _ => one_claim(op, 1000, 5000),
    })
    .await;
    let (state, work) = (Folder::new(), Folder::new());
    let config = config(&shell("pc/alice", &work, "touch started"));
    let waker = Waker::start(addr, config, &state);
    until("more looks", || count(&counts, THE_TASK) >= 3).await;
    waker.quit().await.unwrap();
    assert!(work.names("").is_empty() && state.names("output-").is_empty());
}
