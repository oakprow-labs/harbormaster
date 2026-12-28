//! A server that answers as a test wants, for what a real one cannot be made to do.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use harbormaster_waker::rules::SWITCH_TASK;
use harbormaster_waker::run::End;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::place::{Folder, Waker, config, shell, until};

/// How often each request came.
type Counts = Arc<Mutex<BTreeMap<String, usize>>>;

/// A server whose answers are what `answer` gives for a request and its number, from 1.
async fn server(answer: fn(&str, usize) -> Value) -> (SocketAddr, Counts) {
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
        let op = request["op"].as_str().unwrap().to_owned();
        let number = {
            let mut counts = counts.lock().unwrap();
            let count = counts.entry(op.clone()).or_default();
            *count += 1;
            *count
        };
        let reply = format!("{}\n", answer(&op, number));
        if to.write_all(reply.as_bytes()).await.is_err() {
            return;
        }
    }
}

fn count(counts: &Counts, op: &str) -> usize {
    counts.lock().unwrap().get(op).copied().unwrap_or(0)
}

fn switch(state: &str) -> Value {
    json!({"task": {"id": SWITCH_TASK, "title": "T", "state": state, "version": 0}})
}

/// One open task for pc/alice, and no notes.
fn one_task(op: &str) -> Value {
    match op {
        "get_task" => switch("open"),
        "list_tasks" => json!({"tasks": [
            {"id": "t1", "title": "T", "state": "open", "version": 0, "assignee": "pc/alice"}]}),
        _ => json!({"notes": []}),
    }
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
