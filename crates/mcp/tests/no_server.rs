//! The MCP server when the harbormaster server is missing, or takes a
//! connection and then goes quiet.
//!
//! The frozen peers are scripted by hand. Only the frozen call runs on tokio's
//! paused clock, so the real limits are measured without waiting for them. That
//! clock jumps to the next limit whenever the runtime is idle, also while bytes are
//! on their way through a socket, so [`call_timed`] holds it until they have arrived.

use std::collections::BTreeSet;
use std::future::poll_fn;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::pin::{Pin, pin};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Poll};
use std::time::Duration;

use crewlog::{Store, connect};
use harbormaster::{Server, WriterQueue};
use harbormaster_client::Client;
use harbormaster_mcp::{CALL_LIMIT, CONNECT_LIMIT, MAX_LINE_BYTES, McpServer, serve};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::time::{Instant, timeout};

const FROZEN: &str = "";
/// In place of a reply: the peer closes the connection.
const HANGS_UP: &str = "hangs up";
/// After a reply: the peer closes the connection without waiting for another request.
const CLOSES: &str = "closes";
const NOTE: &str = r#"{"note":{"id":"n1","ts":1,"author":"a","kind":"k","body":"hello"}}"#;
const OPEN: &str = r#"{"task":{"id":"t1","title":"x","state":"open","owner":null,"version":0,"lease_until":null}}"#;
const CLAIMED: &str = r#"{"claimed":true,"lease_until":4102444800}"#;
const HELD: &str = r#"{"task":{"id":"t1","title":"x","state":"claimed","owner":"pc/a","version":1,"lease_until":4102444800}}"#;

/// How long the clock is held in real time before a test gives up on the link.
const STUCK: Duration = Duration::from_secs(30);

/// What a peer has seen, and whether bytes are still due between it and the client.
#[derive(Default)]
struct Link {
    requests: Mutex<Vec<Value>>,
    /// The paused clock does not move by itself until this is dropped.
    hold: Mutex<Option<mpsc::Sender<()>>>,
    /// Nothing more is due once the client has woken up again.
    last_sent: AtomicBool,
}

type Seen = Arc<Link>;

impl Link {
    fn nothing_is_due(&self) {
        *self.hold.lock().unwrap() = None;
    }
}

/// Serves `connections` one after the other. Each lists the bytes sent back for
/// each request: a whole line, part of one, or nothing. The next connection is
/// accepted only once the previous one has been closed, by the other side unless the
/// script says `HANGS_UP`.
async fn scripted(connections: Vec<Vec<String>>) -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Seen::default();
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        'connections: for replies in connections {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            for reply in replies {
                if reply == CLOSES {
                    continue 'connections;
                }
                let mut request = String::new();
                socket.read_line(&mut request).await.unwrap();
                log.requests
                    .lock()
                    .unwrap()
                    .push(serde_json::from_str(&request).unwrap());
                if reply == HANGS_UP {
                    continue 'connections;
                }
                if reply == FROZEN {
                    log.nothing_is_due();
                } else if !reply.ends_with('\n') {
                    log.last_sent.store(true, Ordering::Relaxed);
                }
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
            let _ = socket.read_to_end(&mut Vec::new()).await;
        }
    });
    (addr, seen)
}

fn line(reply: &str) -> String {
    format!("{reply}\n")
}

fn ops(seen: &Seen) -> Vec<String> {
    let requests = seen.requests.lock().unwrap();
    requests
        .iter()
        .map(|r| r["op"].as_str().unwrap().to_owned())
        .collect()
}

fn request(name: &str, args: &Value) -> String {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}})
        .to_string()
}

/// The text of a tool reply, `Err` when the reply is marked as an error.
fn outcome(reply: &str) -> Result<String, String> {
    let reply: Value = serde_json::from_str(reply).unwrap();
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text in {reply}"))
        .to_owned();
    match &reply["result"]["isError"] {
        Value::Bool(false) => Ok(text),
        Value::Bool(true) => Err(text),
        other => panic!("isError is {other}"),
    }
}

async fn call(m: &mut McpServer, name: &str, args: Value) -> Result<String, String> {
    outcome(&m.handle_line(&request(name, &args)).await.expect("a reply"))
}

/// Makes a call that must end exactly when `limit` has passed. The time the bytes need
/// on `link` does not count: a running blocking task keeps tokio's paused clock still.
async fn call_timed(
    m: &mut McpServer,
    link: &Link,
    name: &str,
    args: Value,
    limit: Duration,
) -> Result<String, String> {
    let (hold, released) = mpsc::channel::<()>();
    *link.hold.lock().unwrap() = Some(hold);
    let held = tokio::task::spawn_blocking(move || {
        released.recv_timeout(STUCK) == Err(mpsc::RecvTimeoutError::Disconnected)
    });
    tokio::time::pause();
    let start = Instant::now();
    let mut answer = pin!(call(m, name, args));
    let polled = poll_fn(|cx| {
        if link.last_sent.load(Ordering::Relaxed) {
            link.nothing_is_due();
        }
        answer.as_mut().poll(cx)
    });
    let said = timeout(limit * 10, polled)
        .await
        .unwrap_or_else(|_| panic!("{name} does not end by itself"));
    let took = start.elapsed();
    tokio::time::resume();
    let slack = Duration::from_millis(100);
    assert!(
        (limit..limit + slack).contains(&took),
        "{name} took {took:?}"
    );
    assert!(held.await.unwrap(), "{name}: the link never went quiet");
    said
}

/// Makes a call that must fail exactly when `limit` has passed, and returns what it said.
async fn call_frozen(
    m: &mut McpServer,
    link: &Link,
    name: &str,
    args: Value,
    limit: Duration,
) -> String {
    call_timed(m, link, name, args, limit)
        .await
        .expect_err("a call on a frozen link fails")
}

async fn read_note(m: &mut McpServer) -> Result<String, String> {
    call(m, "note_get", json!({"id": "n1"})).await
}

#[test]
fn the_limits_are_5_seconds_to_connect_and_30_per_call() {
    assert_eq!(CONNECT_LIMIT, Duration::from_secs(5));
    assert_eq!(CALL_LIMIT, Duration::from_secs(30));
}

#[tokio::test]
async fn a_line_over_the_limit_gets_an_error_and_the_next_line_is_served() {
    let prefix = r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"x":""#;
    let suffix = r#""}}"#;
    let at_limit = format!(
        "{prefix}{}{suffix}",
        "a".repeat(MAX_LINE_BYTES - prefix.len() - suffix.len())
    );
    assert_eq!(at_limit.len(), MAX_LINE_BYTES);
    let over = format!("{at_limit} ");
    assert_eq!(over.len(), MAX_LINE_BYTES + 1);
    let input =
        format!("{at_limit}\n{over}\n{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}}\n");

    let mut out = Vec::new();
    serve(
        McpServer::connect_lazy("127.0.0.1:1".parse().unwrap()),
        BufReader::new(input.as_bytes()),
        &mut out,
    )
    .await
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    let replies: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 3, "{text}");
    assert_eq!(replies[0]["id"], 1, "{text}");
    assert_eq!(replies[0]["result"], json!({}), "{text}");
    assert_eq!(replies[1]["id"], Value::Null, "{text}");
    assert_eq!(replies[1]["error"]["code"], -32700, "{text}");
    assert!(
        replies[1]["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&MAX_LINE_BYTES.to_string()),
        "{text}"
    );
    assert_eq!(replies[2]["id"], 2, "{text}");
    assert_eq!(replies[2]["result"], json!({}), "{text}");
}

#[tokio::test]
async fn a_line_that_is_not_utf8_gets_a_parse_error_and_the_next_line_is_served() {
    let mut input = br#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"x":""#.to_vec();
    input.push(0xff);
    input.extend_from_slice(b"\"}}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n");

    let mut out = Vec::new();
    serve(
        McpServer::connect_lazy("127.0.0.1:1".parse().unwrap()),
        BufReader::new(&input[..]),
        &mut out,
    )
    .await
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    let replies: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 2, "{text}");
    assert_eq!(replies[0]["id"], Value::Null, "{text}");
    assert_eq!(replies[0]["error"]["code"], -32700, "{text}");
    assert!(replies[0].get("result").is_none(), "{text}");
    assert_eq!(replies[1]["id"], 2, "{text}");
    assert_eq!(replies[1]["result"], json!({}), "{text}");
}

#[tokio::test]
async fn a_peer_that_never_answers_fails_the_call_and_the_next_one_works() {
    let (addr, seen) = scripted(vec![vec![FROZEN.into()], vec![line(NOTE)]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let add = json!({"author": "a", "kind": "k", "body": "hello"});
    let said = call_frozen(&mut m, &seen, "note_add", add, CALL_LIMIT).await;
    assert!(said.contains("30s"), "{said}");
    assert!(said.contains("may have gone through"), "{said}");
    assert!(said.contains("check the board"), "{said}");
    assert_eq!(ops(&seen), ["insert_note"], "the write is not sent again");

    let next = read_note(&mut m).await.unwrap();
    assert!(next.contains("hello"), "{next}");
    assert_eq!(ops(&seen), ["insert_note", "get_note"]);
}

#[tokio::test]
async fn a_peer_that_stops_half_way_through_a_reply_fails_the_call_and_the_next_one_works() {
    let half = &NOTE[..NOTE.len() / 2];
    let (addr, seen) = scripted(vec![vec![half.into()], vec![line(NOTE)]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let said = call_frozen(&mut m, &seen, "note_get", json!({"id": "n1"}), CALL_LIMIT).await;
    assert!(said.contains("30s"), "{said}");
    assert!(
        !said.contains("may have gone through"),
        "a read writes nothing: {said}"
    );

    let next = read_note(&mut m).await.unwrap();
    assert!(next.contains("hello"), "{next}");
    assert_eq!(ops(&seen), ["get_note", "get_note"]);
}

#[tokio::test]
async fn only_the_calls_that_write_say_that_the_write_may_have_gone_through() {
    let claim = json!({"id": "t1", "owner": "pc/a", "ttl_seconds": 60});
    let renew = json!({"id": "t1", "owner": "pc/a", "version": 1, "ttl_seconds": 60});
    let held = json!({"id": "t1", "owner": "pc/a", "version": 1});
    let cases = [
        ("note_get", json!({"id": "n1"}), false),
        ("note_search", json!({"keyword": "k"}), false),
        ("note_list", json!({}), false),
        ("task_get", json!({"id": "t1"}), false),
        ("task_list", json!({}), false),
        ("task_notes", json!({"id": "t1"}), false),
        (
            "note_add",
            json!({"author": "a", "kind": "k", "body": "b"}),
            true,
        ),
        (
            "note_add",
            json!({"author": "a", "kind": "k", "body": "b", "about": "t1"}),
            true,
        ),
        (
            "task_create",
            json!({"title": "x", "created_by": "pc/a"}),
            true,
        ),
        ("task_claim", claim, true),
        ("task_claim_next", json!({"owner": "pc/a"}), true),
        ("task_renew", renew, true),
        ("task_done", held.clone(), true),
        ("task_fail", held.clone(), true),
        ("task_release", held, true),
        (
            "task_assign",
            json!({"id": "t1", "assignee": "box", "expected_version": 1}),
            true,
        ),
        ("task_unblock", json!({"id": "t1", "blocker": "t0"}), true),
        (
            "task_cancel",
            json!({"id": "t1", "expected_version": 1}),
            true,
        ),
        (
            "task_reopen",
            json!({"id": "t1", "expected_version": 1}),
            true,
        ),
        (
            "failure_report",
            json!({"task": "t1", "claim_version": 1, "kind": "test", "author": "pc/a",
                "summary": "broke"}),
            true,
        ),
        ("failure_list", json!({}), false),
        ("failure_get", json!({"id": "f1"}), false),
        (
            "lesson_propose",
            json!({"failure": "f1", "repo": "web", "text": "x"}),
            true,
        ),
    ];
    for (name, args, writes) in cases {
        let (addr, seen) = scripted(vec![vec![FROZEN.into()]]).await;
        let mut m = McpServer::connect(addr).await.unwrap();
        let said = call_frozen(&mut m, &seen, name, args, CALL_LIMIT).await;
        assert_eq!(
            said.contains("may have gone through"),
            writes,
            "{name}: {said}"
        );
    }
}

/// The limit covers a tool call, not each request it makes.
#[tokio::test]
async fn a_claim_that_went_through_unanswered_is_not_handed_out_again_by_owner_name() {
    let refused = r#"{"reclaimed":false}"#;
    let (addr, seen) = scripted(vec![
        vec![line(OPEN), FROZEN.into()],
        vec![line(HELD), line(refused), line(HELD)],
    ])
    .await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let claim = json!({"id": "t1", "owner": "pc/a"});
    let said = call_frozen(&mut m, &seen, "task_claim", claim.clone(), CALL_LIMIT).await;
    assert!(said.contains("may have gone through"), "{said}");
    assert_eq!(ops(&seen), ["get_task", "claim_task_leased"]);

    let said = call(&mut m, "task_claim", claim).await.unwrap_err();
    assert_eq!(said, "t1 is held by pc/a until 4102444800");
}

/// Nobody else can tell the agent the version of its claim, so the claim is reported.
#[tokio::test]
async fn a_claim_is_reported_when_the_request_for_its_notes_gets_no_answer() {
    for reply in [FROZEN, r#"{"notes":["#, HANGS_UP] {
        let (addr, seen) = scripted(vec![
            vec![line(OPEN), line(CLAIMED), reply.into()],
            vec![line(NOTE)],
        ])
        .await;
        let mut m = McpServer::connect(addr).await.unwrap();
        let claim = json!({"id": "t1", "owner": "pc/a"});
        let said = if reply == HANGS_UP {
            call(&mut m, "task_claim", claim).await
        } else {
            call_timed(&mut m, &seen, "task_claim", claim, Duration::from_secs(5)).await
        };
        let said: Value = serde_json::from_str(&said.unwrap()).unwrap();
        assert_eq!(said["claimed"], true, "{said}");
        assert_eq!(said["version"], 1, "{said}");
        assert_eq!(said.get("notes"), Some(&Value::Null), "{said}");
        assert_eq!(
            ops(&seen),
            ["get_task", "claim_task_leased", "list_notes"],
            "the claim is not sent again"
        );

        let next = read_note(&mut m).await.unwrap();
        assert!(next.contains("hello"), "{next}");
    }
}

/// The lessons have what the notes left of their 5 seconds, not 5 more.
#[tokio::test]
async fn a_claim_is_reported_when_the_request_for_its_lessons_gets_no_answer() {
    let open = OPEN.replacen(r#""id":"t1""#, r#""id":"t1","repo":"web""#, 1);
    for reply in [FROZEN, r#"{"lessons":["#, HANGS_UP] {
        let (addr, seen) = scripted(vec![
            vec![
                line(&open),
                line(CLAIMED),
                line(r#"{"notes":[]}"#),
                reply.into(),
            ],
            vec![line(NOTE)],
        ])
        .await;
        let mut m = McpServer::connect(addr).await.unwrap();
        let claim = json!({"id": "t1", "owner": "pc/a"});
        let said = if reply == HANGS_UP {
            call(&mut m, "task_claim", claim).await
        } else {
            call_timed(&mut m, &seen, "task_claim", claim, Duration::from_secs(5)).await
        };
        let said: Value = serde_json::from_str(&said.unwrap()).unwrap();
        assert_eq!(said["claimed"], true, "{said}");
        assert_eq!(said["notes"], 0, "{said}");
        assert_eq!(said.get("lessons"), None, "{said}");
        assert_eq!(
            ops(&seen),
            [
                "get_task",
                "claim_task_leased",
                "list_notes",
                "show_lessons"
            ]
        );
        let next = read_note(&mut m).await.unwrap();
        assert!(next.contains("hello"), "{next}");
    }
}

/// Passes one connection on to `to`. Everything needs at least `delay` of real time.
fn slow_link(to: SocketAddr, delay: Duration) -> SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (near, _) = listener.accept().unwrap();
        let far = std::net::TcpStream::connect(to).unwrap();
        let ways = [
            (near.try_clone().unwrap(), far.try_clone().unwrap()),
            (far, near),
        ];
        for (mut from, mut to) in ways {
            std::thread::spawn(move || {
                let mut bytes = [0; 4096];
                while let Ok(n @ 1..) = from.read(&mut bytes) {
                    std::thread::sleep(delay);
                    if to.write_all(&bytes[..n]).is_err() {
                        break;
                    }
                }
                let _ = to.shutdown(std::net::Shutdown::Write);
            });
        }
    });
    addr
}

/// The clock that is stopped for a call must not run on while bytes are on their way.
#[tokio::test]
async fn the_time_that_bytes_need_on_a_slow_link_is_not_counted() {
    let delay = Duration::from_millis(5);
    for (reply, deliveries) in [(FROZEN, 5), (r#"{"notes":["#, 6)] {
        let replies = vec![line(OPEN), line(CLAIMED), reply.into()];
        let (addr, seen) = scripted(vec![replies]).await;
        let mut m = McpServer::connect(slow_link(addr, delay)).await.unwrap();
        let claim = json!({"id": "t1", "owner": "pc/a"});
        let start = std::time::Instant::now();
        let limit = Duration::from_secs(5);
        let said = call_timed(&mut m, &seen, "task_claim", claim, limit).await;
        assert!(
            start.elapsed() >= delay * deliveries,
            "the limit passed before the last bytes had arrived"
        );
        let said: Value = serde_json::from_str(&said.unwrap()).unwrap();
        assert_eq!(said["claimed"], true, "{said}");
        assert_eq!(said.get("notes"), Some(&Value::Null), "{said}");
        assert_eq!(ops(&seen), ["get_task", "claim_task_leased", "list_notes"]);
    }
}

/// The request for the notes gets what the claim left of the 30 seconds, not 5 more.
#[tokio::test]
async fn a_slow_claim_and_its_notes_end_within_the_limit_of_one_call() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Seen::default();
    let link = Arc::clone(&seen);
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        for (reply, after) in [(line(OPEN), 0), (line(CLAIMED), 28), (FROZEN.into(), 0)] {
            socket.read_line(&mut String::new()).await.unwrap();
            tokio::time::advance(Duration::from_secs(after)).await;
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
        link.nothing_is_due();
        let _ = socket.read_to_end(&mut Vec::new()).await;
    });
    let mut m = McpServer::connect(addr).await.unwrap();
    let claim = json!({"id": "t1", "owner": "pc/a"});
    let said = call_timed(&mut m, &seen, "task_claim", claim, CALL_LIMIT).await;
    let said: Value = serde_json::from_str(&said.unwrap()).unwrap();
    assert_eq!(said["claimed"], true, "{said}");
    assert_eq!(said.get("notes"), Some(&Value::Null), "{said}");
}

#[tokio::test]
async fn a_peer_that_never_accepts_fails_the_call_at_the_connect_limit() {
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(1).unwrap();
    let addr = listener.local_addr().unwrap();
    let mut queue = Vec::new();
    while let Ok(s) = timeout(Duration::from_millis(200), TcpStream::connect(addr)).await {
        queue.push(s.unwrap());
    }

    let mut m = McpServer::connect_lazy(addr);
    let add = json!({"author": "a", "kind": "k", "body": "b"});
    let nobody = Link {
        last_sent: true.into(),
        ..Link::default()
    };
    let said = call_frozen(&mut m, &nobody, "note_add", add, CONNECT_LIMIT).await;
    assert!(said.contains("cannot reach harbormaster"), "{said}");
    assert!(said.contains("5s"), "{said}");
    assert!(
        !said.contains("may have gone through"),
        "nothing was sent: {said}"
    );

    drop(queue);
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut socket = BufReader::new(socket);
                let mut request = String::new();
                while matches!(socket.read_line(&mut request).await, Ok(n) if n > 0) {
                    socket.write_all(line(NOTE).as_bytes()).await.unwrap();
                }
            });
        }
    });
    let next = read_note(&mut m).await.unwrap();
    assert!(next.contains("hello"), "{next}");
}

#[tokio::test]
async fn a_wrapped_connection_that_timed_out_is_not_used_again() {
    let (addr, seen) = scripted(vec![vec![FROZEN.into(), line(NOTE)]]).await;
    let mut m = McpServer::new(Client::connect(addr).await.unwrap());
    call_frozen(&mut m, &seen, "note_get", json!({"id": "n1"}), CALL_LIMIT).await;
    let said = read_note(&mut m).await.unwrap_err();
    assert!(said.contains("connect again"), "{said}");
    assert_eq!(ops(&seen), ["get_note"]);
}

/// Every tool with the arguments a call needs, and whether it writes.
fn every_tool() -> Vec<(&'static str, Value, bool)> {
    let finish = json!({"id": "t1", "owner": "pc/a", "version": 1});
    vec![
        (
            "note_add",
            json!({"author": "a", "kind": "k", "body": "b"}),
            true,
        ),
        (
            "note_add",
            json!({"author": "a", "kind": "k", "body": "b", "about": "t1"}),
            true,
        ),
        (
            "note_add",
            json!({"author": "a", "kind": "k", "body": "b", "task": "t1", "version": 1}),
            true,
        ),
        ("note_get", json!({"id": "n1"}), false),
        ("note_search", json!({"keyword": "k"}), false),
        ("note_list", json!({}), false),
        (
            "task_create",
            json!({"title": "x", "created_by": "pc/a"}),
            true,
        ),
        ("task_claim", json!({"id": "t1", "owner": "pc/a"}), true),
        ("task_claim_next", json!({"owner": "pc/a"}), true),
        (
            "task_renew",
            json!({"id": "t1", "owner": "pc/a", "version": 1, "ttl_seconds": 60}),
            true,
        ),
        ("task_get", json!({"id": "t1"}), false),
        ("task_list", json!({}), false),
        ("task_notes", json!({"id": "t1"}), false),
        ("task_done", finish.clone(), true),
        ("task_fail", finish.clone(), true),
        ("task_release", finish, true),
        (
            "task_assign",
            json!({"id": "t1", "assignee": "box", "expected_version": 1}),
            true,
        ),
        ("task_unblock", json!({"id": "t1", "blocker": "t0"}), true),
        (
            "task_cancel",
            json!({"id": "t1", "expected_version": 1}),
            true,
        ),
        (
            "task_reopen",
            json!({"id": "t1", "expected_version": 1}),
            true,
        ),
        (
            "failure_report",
            json!({"id": "f1", "task": "t1", "claim_version": 1, "kind": "test",
                "author": "pc/a", "summary": "broke"}),
            true,
        ),
        ("failure_list", json!({}), false),
        ("failure_get", json!({"id": "f1"}), false),
        (
            "lesson_propose",
            json!({"id": "l1", "failure": "f1", "repo": "web", "paths": [],
                "text": "check it"}),
            true,
        ),
    ]
}

#[tokio::test]
async fn the_table_of_every_tool_has_every_tool() {
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string();
    let mut m = McpServer::connect_lazy("127.0.0.1:1".parse().unwrap());
    let reply: Value = serde_json::from_str(&m.handle_line(&list).await.unwrap()).unwrap();
    let tools = reply["result"]["tools"].as_array().unwrap();
    let listed: BTreeSet<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    let tried: BTreeSet<&str> = every_tool().iter().map(|(name, ..)| *name).collect();
    assert_eq!(tried, listed);
}

/// A cut or a malformed reply line is a failure, never a success or a claim that
/// repeating a write is safe. The next call works.
#[tokio::test]
async fn every_tool_fails_and_gives_retry_advice_when_the_link_is_cut_or_mangled() {
    for (name, args, writes) in every_tool() {
        // A claim reads the task first. That read is answered, so the claim itself fails.
        let first: Vec<String> = if name == "task_claim" {
            vec![line(OPEN)]
        } else {
            Vec::new()
        };
        let sent = first.len() + 1;
        let script = |replies: Vec<String>| [first.clone(), replies].concat();

        // Cut: the peer closes before sending any reply.
        let (addr, seen) = scripted(vec![script(vec![HANGS_UP.into()]), vec![line(NOTE)]]).await;
        let mut m = McpServer::connect(addr).await.unwrap();
        let said = call(&mut m, name, args.clone())
            .await
            .expect_err("a cut fails the call");
        assert_eq!(
            said.contains("may have gone through"),
            writes,
            "{name}: {said}"
        );
        if writes {
            assert!(said.contains("check the board"), "{name}: {said}");
            assert!(!said.contains("safe to repeat"), "{name}: {said}");
        } else {
            assert!(said.contains("safe to repeat"), "{name}: {said}");
        }
        if name == "task_claim" {
            assert!(said.contains("do not work on it"), "{name}: {said}");
            assert!(said.contains("version"), "{name}: {said}");
            assert!(said.contains("lease"), "{name}: {said}");
        }
        assert_eq!(ops(&seen).len(), sent, "{name}: the call is not retried");
        assert!(read_note(&mut m).await.unwrap().contains("hello"));
        assert_eq!(
            ops(&seen).len(),
            sent + 1,
            "{name}: the next call reconnects"
        );

        // Half a reply line with its newline: a protocol error, after the server got
        // the request. The complete line was read, so the connection stays usable.
        let mangled = script(vec![line(r#"{"ok":"#), line(NOTE)]);
        let (addr, seen) = scripted(vec![mangled]).await;
        let mut m = McpServer::connect(addr).await.unwrap();
        let said = call(&mut m, name, args)
            .await
            .expect_err("a mangled reply fails the call");
        assert!(said.starts_with("protocol: "), "{name}: {said}");
        assert_eq!(
            said.contains("may have gone through"),
            writes,
            "{name}: {said}"
        );
        if writes {
            assert!(said.contains("check the board"), "{name}: {said}");
        } else {
            assert!(said.contains("safe to repeat"), "{name}: {said}");
        }
        assert_eq!(ops(&seen).len(), sent, "{name}: no retry");
        assert!(read_note(&mut m).await.unwrap().contains("hello"));
        assert_eq!(
            ops(&seen).len(),
            sent + 1,
            "{name}: the connection is reused"
        );
    }
}

#[tokio::test]
async fn an_over_limit_reply_gives_retry_advice_and_does_not_reuse_the_connection() {
    let (addr, seen) = scripted(vec![vec![line(r#"{"ok":true}"#)]]).await;
    let mut client = Client::connect(addr).await.unwrap();
    client.set_reply_limit(Some(4));
    let mut m = McpServer::new(client);
    let add = json!({"author": "a", "kind": "k", "body": "hello"});
    let said = call(&mut m, "note_add", add).await.unwrap_err();
    assert!(said.contains("over the limit"), "{said}");
    assert!(said.contains("may have gone through"), "{said}");
    assert!(said.contains("check the board"), "{said}");
    assert_eq!(ops(&seen), ["insert_note"], "the write is not sent again");
    let next = read_note(&mut m).await.unwrap_err();
    assert!(next.contains("connect again"), "{next}");

    let (addr, seen) = scripted(vec![vec![line(NOTE)]]).await;
    let mut client = Client::connect(addr).await.unwrap();
    client.set_reply_limit(Some(4));
    let mut m = McpServer::new(client);
    let said = read_note(&mut m).await.unwrap_err();
    assert!(said.contains("over the limit"), "{said}");
    assert!(said.contains("safe to repeat"), "{said}");
    assert!(!said.contains("may have gone through"), "{said}");
    assert_eq!(ops(&seen), ["get_note"]);
}

#[tokio::test]
async fn an_already_interrupted_client_does_not_say_a_write_may_have_gone_through() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let after_the_first = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        socket.read_line(&mut String::new()).await.unwrap();
        socket
            .write_all(line(r#"{"ok":true}"#).as_bytes())
            .await
            .unwrap();
        // The client leaves part of the reply unread, so closing may reset the connection.
        let mut rest = Vec::new();
        let _ = socket.read_to_end(&mut rest).await;
        String::from_utf8(rest).unwrap()
    });
    let mut client = Client::connect(addr).await.unwrap();
    client.set_reply_limit(Some(4));
    assert!(client.get_note("n1").await.is_err());
    let mut m = McpServer::new(client);
    let add = json!({"author": "a", "kind": "k", "body": "hello"});
    let said = call(&mut m, "note_add", add).await.unwrap_err();
    assert_eq!(said, "an earlier call was interrupted; connect again");
    drop(m);
    let sent = after_the_first.await.unwrap();
    assert_eq!(sent, "", "the interrupted client sends nothing");
}

#[tokio::test]
async fn a_write_that_stops_half_way_through_its_reply_says_it_may_have_gone_through() {
    let (addr, seen) = scripted(vec![vec![r#"{"ok":true"#.into()], vec![line(NOTE)]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let add = json!({"author": "a", "kind": "k", "body": "hello"});
    let said = call_frozen(&mut m, &seen, "note_add", add, CALL_LIMIT).await;
    assert!(said.contains("30s"), "{said}");
    assert!(said.contains("may have gone through"), "{said}");
    assert!(said.contains("check the board"), "{said}");
    assert_eq!(ops(&seen), ["insert_note"], "the write is not sent again");
    assert!(read_note(&mut m).await.unwrap().contains("hello"));
    assert_eq!(ops(&seen), ["insert_note", "get_note"]);
}

#[tokio::test]
async fn a_claim_cut_after_it_was_sent_is_not_reported_as_a_claim() {
    let (addr, seen) = scripted(vec![vec![line(OPEN), HANGS_UP.into()]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let claim = json!({"id": "t1", "owner": "pc/a"});
    let said = call(&mut m, "task_claim", claim).await.unwrap_err();
    assert!(said.contains("may have gone through"), "{said}");
    assert!(said.contains("do not work on it"), "{said}");
    assert!(said.contains("nobody got its version"), "{said}");
    assert!(said.contains("once its lease has ended"), "{said}");
    assert_eq!(ops(&seen), ["get_task", "claim_task_leased"]);
}

#[tokio::test]
async fn task_claim_next_returns_a_task_with_the_notes_and_lessons_of_the_reply() {
    const TASK: &str = r#"{"task":{"id":"t2","title":"fix the login test","state":"claimed","owner":"pc/a","version":5,"lease_until":4102444800,"repo":"web","assignee":null,"created_by":"lead","created_at":1766275200,"updated_at":1766275300,"brief":"Run it 50 times.","blocked_by":[]},"taken_over":true}"#;
    const TASK_FALSE: &str = r#"{"task":{"id":"t3","title":"fix the signup test","state":"claimed","owner":"pc/b","version":7,"lease_until":4102444900,"repo":"api","assignee":null,"created_by":"lead","created_at":1766275200,"updated_at":1766275300,"brief":"Run it 60 times.","blocked_by":[]},"taken_over":false}"#;
    const NOTES: &str = r#"{"notes":[{"id":"n1","ts":1,"author":"pc/b","kind":"handoff","body":"a","task":"t2","received_at":2},{"id":"n2","ts":2,"author":"pc/b","kind":"observation","body":"b","task":"t2","received_at":3}]}"#;
    const NOTES_T3: &str = r#"{"notes":[{"id":"n1","ts":1,"author":"pc/b","kind":"handoff","body":"a","task":"t3","received_at":2}]}"#;
    const LESSONS: &str = r#"{"lessons":[{"id":"l1","failure":"f1","repo":"web","paths":["a.rs"],"text":"check it","test":null,"state":"active","times_shown":1,"times_failed_after":0}]}"#;
    const LESSONS_API: &str = r#"{"lessons":[{"id":"l2","failure":"f2","repo":"api","paths":["b.rs"],"text":"check that","test":null,"state":"active","times_shown":1,"times_failed_after":0}]}"#;
    let (addr, seen) = scripted(vec![vec![
        line(TASK),
        line(NOTES),
        line(LESSONS),
        line(TASK_FALSE),
        line(NOTES_T3),
        line(LESSONS_API),
    ]])
    .await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let said = call(&mut m, "task_claim_next", json!({"owner": "pc/a"}))
        .await
        .unwrap();
    let said: Value = serde_json::from_str(&said).unwrap();
    assert_eq!(said["claimed"], true, "{said}");
    assert_eq!(said["id"], "t2", "{said}");
    assert_eq!(said["owner"], "pc/a", "{said}");
    assert_eq!(said["ttl_seconds"], 900, "{said}");
    assert_eq!(said["version"], 5, "{said}");
    assert_eq!(said["lease_until"], 4102444800_i64, "{said}");
    assert_eq!(said["title"], "fix the login test", "{said}");
    assert_eq!(said["repo"], "web", "{said}");
    assert_eq!(said["brief"], "Run it 50 times.", "{said}");
    assert_eq!(said["taken_over"], true, "{said}");
    assert_eq!(said["notes"], 2, "{said}");
    assert_eq!(said["lessons"]["shown"][0]["id"], "l1", "{said}");
    let said = call(
        &mut m,
        "task_claim_next",
        json!({"owner": "pc/b", "repo": "web", "ttl_seconds": 60}),
    )
    .await
    .unwrap();
    let said: Value = serde_json::from_str(&said).unwrap();
    assert_eq!(said["claimed"], true, "{said}");
    assert_eq!(said["id"], "t3", "{said}");
    assert_eq!(said["owner"], "pc/b", "{said}");
    assert_eq!(said["ttl_seconds"], 60, "{said}");
    assert_eq!(said["version"], 7, "{said}");
    assert_eq!(said["lease_until"], 4102444900_i64, "{said}");
    assert_eq!(said["title"], "fix the signup test", "{said}");
    assert_eq!(said["repo"], "api", "{said}");
    assert_eq!(said["brief"], "Run it 60 times.", "{said}");
    assert_eq!(said["taken_over"], false, "{said}");
    assert_eq!(said["notes"], 1, "{said}");
    assert_eq!(said["lessons"]["shown"][0]["id"], "l2", "{said}");
    assert_eq!(
        ops(&seen),
        [
            "claim_next_task",
            "list_notes",
            "show_lessons",
            "claim_next_task",
            "list_notes",
            "show_lessons"
        ]
    );
    let requests = seen.requests.lock().unwrap();
    assert_eq!(
        requests[0],
        json!({"op": "claim_next_task", "owner": "pc/a", "ttl": 900})
    );
    assert_eq!(requests[1], json!({"op": "list_notes", "task": "t2"}));
    assert_eq!(requests[2], json!({"op": "show_lessons", "repo": "web"}));
    assert_eq!(
        requests[3],
        json!({"op": "claim_next_task", "owner": "pc/b", "repo": "web", "ttl": 60})
    );
    assert_eq!(requests[4], json!({"op": "list_notes", "task": "t3"}));
    assert_eq!(requests[5], json!({"op": "show_lessons", "repo": "api"}));
}

#[tokio::test]
async fn task_claim_next_ttl_refusal_is_said_to_be_the_arguments_fault() {
    let refused = r#"{"error":"bad configuration: ttl must be at most 28800 seconds; renew the lease for longer work"}"#;
    let (addr, seen) = scripted(vec![vec![line(refused)]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let said = call(
        &mut m,
        "task_claim_next",
        json!({"owner": "pc/a", "ttl_seconds": 28801}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        said,
        "server: `ttl_seconds` must be at most 28800 seconds; renew the lease for longer work"
    );
    assert_eq!(ops(&seen), ["claim_next_task"]);
    let requests = seen.requests.lock().unwrap();
    assert_eq!(
        requests[0],
        json!({"op": "claim_next_task", "owner": "pc/a", "ttl": 28801})
    );
}

#[tokio::test]
async fn task_claim_next_with_nothing_ready_answers_claimed_false_and_asks_nothing() {
    let (addr, seen) = scripted(vec![vec![line(r#"{"task":null}"#)]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let said = call(
        &mut m,
        "task_claim_next",
        json!({"owner": "pc/a", "repo": "web", "ttl_seconds": 0}),
    )
    .await
    .unwrap();
    assert_eq!(said, r#"{"claimed":false}"#);
    assert_eq!(ops(&seen), ["claim_next_task"]);
    let requests = seen.requests.lock().unwrap();
    assert_eq!(
        requests[0],
        json!({"op": "claim_next_task", "owner": "pc/a", "repo": "web", "ttl": 0})
    );
}

#[tokio::test]
async fn task_claim_next_on_a_busy_database_says_nothing_was_claimed_and_to_call_again() {
    let (addr, seen) = scripted(vec![vec![
        line(r#"{"error":"database busy after 16 attempts"}"#),
        line(r#"{"error":"database busy after 1 attempts"}"#),
    ]])
    .await;
    let mut m = McpServer::connect(addr).await.unwrap();
    for attempts in [16, 1] {
        let said = call(&mut m, "task_claim_next", json!({"owner": "pc/a"}))
            .await
            .unwrap_err();
        assert_eq!(
            said,
            format!(
                "nothing was claimed: server: database busy after {attempts} attempts. Call task_claim_next again after a few seconds"
            )
        );
    }
    assert_eq!(ops(&seen), ["claim_next_task", "claim_next_task"]);
}

#[tokio::test]
async fn task_claim_next_on_an_old_server_says_nothing_was_claimed() {
    let old = r#"{"error":"bad request: unknown variant `claim_next_task`, expected one of `insert_note`, `insert_task` at line 1 column 20"}"#;
    let (addr, seen) = scripted(vec![vec![line(old)]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let said = call(&mut m, "task_claim_next", json!({"owner": "pc/a"}))
        .await
        .unwrap_err();
    assert!(said.contains("nothing was claimed"), "{said}");
    assert!(said.contains("task_claim_next"), "{said}");
    assert!(said.contains("upgrade the server"), "{said}");
    assert_eq!(ops(&seen), ["claim_next_task"]);
}

#[tokio::test]
async fn task_claim_next_advises_looking_for_the_claimed_task_when_the_link_is_cut() {
    let (addr, seen) = scripted(vec![vec![HANGS_UP.into()], vec![line(r#"{"task":null}"#)]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let said = call(&mut m, "task_claim_next", json!({"owner": "pc/a"}))
        .await
        .unwrap_err();
    for part in [
        "may have gone through",
        "check the board",
        "may have been claimed under this name",
        "task_list",
        "claimed",
        "do not work on it",
        "nobody got its version",
        "lease ends",
        "asking again takes another task",
    ] {
        assert!(said.contains(part), "missing {part:?}: {said}");
    }
    assert_eq!(ops(&seen), ["claim_next_task"], "the tool is not repeated");
    let next = call(&mut m, "task_claim_next", json!({"owner": "pc/a"}))
        .await
        .unwrap();
    assert_eq!(next, r#"{"claimed":false}"#);
    assert_eq!(ops(&seen), ["claim_next_task", "claim_next_task"]);
}

#[tokio::test]
async fn no_answer_to_task_claim_next_fails_on_the_call_limit_and_keeps_the_advice() {
    let (addr, seen) = scripted(vec![vec![FROZEN.into()], vec![line(r#"{"task":null}"#)]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let said = call_frozen(
        &mut m,
        &seen,
        "task_claim_next",
        json!({"owner": "pc/a"}),
        CALL_LIMIT,
    )
    .await;
    assert!(said.contains("30s"), "{said}");
    assert!(said.contains("may have gone through"), "{said}");
    assert!(said.contains("task_list"), "{said}");
    assert!(said.contains("do not work on it"), "{said}");
    assert_eq!(ops(&seen), ["claim_next_task"]);
    let next = call(&mut m, "task_claim_next", json!({"owner": "pc/a"}))
        .await
        .unwrap();
    assert_eq!(next, r#"{"claimed":false}"#);
    assert_eq!(ops(&seen), ["claim_next_task", "claim_next_task"]);
}

#[tokio::test]
async fn task_claim_next_refuses_arguments_before_anything_is_sent() {
    let (addr, seen) = scripted(vec![vec![line(r#"{"task":null}"#)]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    for (args, part) in [
        (json!({}), "`owner` is missing"),
        (json!({"owner": "alice"}), "`owner` must be your name"),
        (json!({"owner": null}), "`owner` is missing"),
        (json!({"owner": "pc/a", "repo": 5}), "`repo`"),
        (json!({"owner": "pc/a", "repo": ""}), "`repo`"),
        (json!({"owner": "pc/a", "ttl_seconds": -1}), "`ttl_seconds`"),
        (
            json!({"owner": "pc/a", "ttl_seconds": "900"}),
            "`ttl_seconds`",
        ),
        (json!({"owner": "pc/a", "extra": 1}), "extra"),
        (json!({"owner": "pc/a", "extra": null}), "extra"),
    ] {
        let said = call(&mut m, "task_claim_next", args.clone())
            .await
            .unwrap_err();
        assert!(said.contains(part), "{args}: {said}");
    }
    assert!(ops(&seen).is_empty(), "nothing was sent");
    let next = call(&mut m, "task_claim_next", json!({"owner": "pc/a"}))
        .await
        .unwrap();
    assert_eq!(next, r#"{"claimed":false}"#);
    assert_eq!(ops(&seen), ["claim_next_task"]);
}

#[tokio::test]
async fn a_cut_on_the_read_after_a_false_reply_is_still_an_error() {
    // task_notes reads the task again when the note list is empty.
    let (addr, seen) = scripted(vec![vec![line(r#"{"notes":[]}"#), HANGS_UP.into()]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let said = call(&mut m, "task_notes", json!({"id": "t1"}))
        .await
        .unwrap_err();
    assert!(said.contains("closed the connection"), "{said}");
    assert!(said.contains("safe to repeat"), "{said}");
    assert_eq!(ops(&seen), ["list_notes", "get_task"]);

    // task_assign reads the task again to say why nothing changed.
    let (addr, seen) = scripted(vec![vec![line(r#"{"assigned":false}"#), HANGS_UP.into()]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    let assign = json!({"id": "t1", "assignee": "box", "expected_version": 1});
    let said = call(&mut m, "task_assign", assign).await.unwrap_err();
    assert!(said.contains("closed the connection"), "{said}");
    assert!(said.contains("safe to repeat"), "{said}");
    assert!(!said.contains("may have gone through"), "{said}");
    assert_eq!(ops(&seen), ["assign_task", "get_task"]);
}

/// A call that fails on a read before any write, or after the server said it wrote
/// nothing, has changed nothing.
#[tokio::test]
async fn a_failed_read_in_a_write_tool_says_that_nothing_was_changed() {
    let claim = json!({"id": "t1", "owner": "pc/a"});
    let at = json!({"id": "t1", "expected_version": 1});
    let assign = json!({"id": "t1", "assignee": "box", "expected_version": 1});
    let cases = [
        ("task_claim", claim.clone(), vec![], vec!["get_task"]),
        (
            "task_claim",
            claim,
            vec![line(HELD), line(r#"{"reclaimed":false}"#)],
            vec!["get_task", "reclaim_expired", "get_task"],
        ),
        (
            "task_assign",
            assign,
            vec![line(r#"{"assigned":false}"#)],
            vec!["assign_task", "get_task"],
        ),
        (
            "task_cancel",
            at.clone(),
            vec![line(r#"{"cancelled":false}"#)],
            vec!["cancel_task", "get_task"],
        ),
        (
            "task_reopen",
            at,
            vec![line(r#"{"reopened":false}"#)],
            vec!["reopen_task", "get_task"],
        ),
    ];
    for (name, args, before, sent) in cases {
        for failure in [HANGS_UP.to_owned(), line(r#"{"task":"#)] {
            let mut replies = before.clone();
            replies.push(failure);
            let (addr, seen) = scripted(vec![replies]).await;
            let mut m = McpServer::connect(addr).await.unwrap();
            let said = call(&mut m, name, args.clone()).await.unwrap_err();
            assert!(
                said.ends_with(". Nothing was changed, so it is safe to repeat"),
                "{name}: {said}"
            );
            assert!(!said.contains("may have gone through"), "{name}: {said}");
            assert_eq!(ops(&seen), sent, "{name}");
        }
    }
}

#[tokio::test]
async fn the_binary_lists_its_tools_with_no_server_and_works_once_one_is_up() {
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = free.local_addr().unwrap().to_string();
    drop(free);
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_harbormaster-mcp"))
        .arg(&addr)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut ask = async |request: String| {
        // A binary that has exited is reported by the missing reply below.
        let _ = stdin.write_all(line(&request).as_bytes()).await;
        timeout(Duration::from_secs(20), stdout.next_line())
            .await
            .expect("a reply in time")
            .unwrap()
            .expect("the binary is still running")
    };

    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string();
    let tools: Value = serde_json::from_str(&ask(list).await).unwrap();
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 22);

    let create = request("task_create", &json!({"title": "x", "created_by": "pc/a"}));
    let said = outcome(&ask(create.clone()).await).unwrap_err();
    assert!(
        said.contains(&format!("cannot reach harbormaster at {addr}")),
        "{said}"
    );

    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    let server = Server::bind(&addr, WriterQueue::new(Arc::new(db)))
        .await
        .unwrap();
    tokio::spawn(server.serve());
    outcome(&ask(create).await).expect("the call works once the server is up");
    let tasks = outcome(&ask(request("task_list", &json!({}))).await).unwrap();
    let tasks: Value = serde_json::from_str(&tasks).unwrap();
    assert_eq!(
        tasks["tasks"].as_array().unwrap().len(),
        1,
        "the call that failed was not repeated: {tasks}"
    );
}

/// The replies of `serve` to `input`, which no backend is needed for.
async fn served(input: &str) -> Vec<Value> {
    let mut out = Vec::new();
    serve(
        McpServer::connect_lazy("127.0.0.1:1".parse().unwrap()),
        BufReader::new(input.as_bytes()),
        &mut out,
    )
    .await
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// A writer that only delivers what was written when it is flushed.
struct FlushOnly {
    pending: Vec<u8>,
    flushed: Vec<u8>,
}

impl AsyncWrite for FlushOnly {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.get_mut().pending.extend_from_slice(buf);
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        this.flushed.append(&mut this.pending);
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn a_reply_is_flushed_after_it_is_written() {
    let input = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let mut out = FlushOnly {
        pending: Vec::new(),
        flushed: Vec::new(),
    };
    serve(
        McpServer::connect_lazy("127.0.0.1:1".parse().unwrap()),
        BufReader::new(input.as_bytes()),
        &mut out,
    )
    .await
    .unwrap();
    let text = String::from_utf8(out.flushed).unwrap();
    let reply: Value = serde_json::from_str(text.trim_end()).unwrap();
    assert_eq!(reply["id"], 1, "{reply}");
    assert_eq!(reply["result"], json!({}), "{reply}");
}

#[tokio::test]
async fn a_blank_line_is_skipped_and_the_next_line_is_served() {
    let replies = served("   \n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n").await;
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert_eq!(replies[0]["id"], 1, "{replies:?}");
    assert_eq!(replies[0]["result"], json!({}), "{replies:?}");
}

#[tokio::test]
async fn a_last_line_without_a_newline_is_served() {
    let replies = served(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).await;
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert_eq!(replies[0]["id"], 1, "{replies:?}");
    assert_eq!(replies[0]["result"], json!({}), "{replies:?}");
}

/// One byte over is found too long when the line ends, two while it is still being read.
#[tokio::test]
async fn a_last_line_over_the_limit_without_a_newline_gets_an_error() {
    for over in [1, 2] {
        let replies = served(&"a".repeat(MAX_LINE_BYTES + over)).await;
        assert_eq!(replies.len(), 1, "{over} over");
        assert_eq!(replies[0]["id"], Value::Null, "{replies:?}");
        assert_eq!(replies[0]["error"]["code"], -32700, "{replies:?}");
        let said = replies[0]["error"]["message"].as_str().unwrap();
        assert!(said.contains("line too long"), "{said}");
    }
}

#[tokio::test]
async fn a_line_of_the_limit_that_ends_in_crlf_is_served() {
    let prefix = r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"x":""#;
    let suffix = r#""}}"#;
    let fill = "a".repeat(MAX_LINE_BYTES - prefix.len() - suffix.len());
    let replies = served(&format!("{prefix}{fill}{suffix}\r\n")).await;
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["id"], 1, "{replies:?}");
    assert_eq!(replies[0]["result"], json!({}), "{replies:?}");
}

/// `serve` limits what it reads; a line handed to `handle_line` is already in memory.
#[tokio::test]
async fn handle_line_answers_a_line_of_any_length() {
    let ping = json!({"jsonrpc":"2.0","id":1,"method":"ping",
        "params":{"x": "a".repeat(MAX_LINE_BYTES)}});
    let mut m = McpServer::connect_lazy("127.0.0.1:1".parse().unwrap());
    let reply = m.handle_line(&ping.to_string()).await.expect("a reply");
    let reply: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["id"], 1, "{reply}");
    assert_eq!(reply["result"], json!({}), "{reply}");
}

/// A server that was restarted while a session was idle. Nothing of the next request has been
/// sent, so it goes on a new connection.
#[tokio::test]
async fn a_connection_closed_while_idle_is_reopened_before_anything_is_sent() {
    let finish = json!({"id": "t1", "owner": "pc/a", "version": 1});
    let (addr, seen) = scripted(vec![
        vec![line(NOTE), CLOSES.into()],
        vec![line(r#"{"released":true}"#)],
    ])
    .await;
    let mut m = McpServer::connect(addr).await.unwrap();
    assert!(read_note(&mut m).await.unwrap().contains("hello"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let said = call(&mut m, "task_release", finish).await.unwrap();
    assert!(said.contains("open"), "{said}");
    assert_eq!(ops(&seen), ["get_note", "release_task"]);
}

/// The server closes after the connection was found open: the write has been sent, so it is
/// not sent again, although another connection could be had.
#[tokio::test]
async fn a_write_is_not_repeated_when_the_server_closes_as_it_is_sent() {
    let finish = json!({"id": "t1", "owner": "pc/a", "version": 1});
    let (addr, seen) = scripted(vec![vec![line(NOTE), HANGS_UP.into()], vec![line(NOTE)]]).await;
    let mut m = McpServer::connect(addr).await.unwrap();
    assert!(read_note(&mut m).await.unwrap().contains("hello"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let said = call(&mut m, "task_release", finish).await.unwrap_err();
    assert!(said.contains("may have gone through"), "{said}");
    assert!(read_note(&mut m).await.unwrap().contains("hello"));
    assert_eq!(ops(&seen), ["get_note", "release_task", "get_note"]);
}

/// The write stands although its notes cannot be counted.
#[tokio::test]
async fn a_renewal_and_a_finish_stand_when_the_notes_cannot_be_read() {
    let held = json!({"id": "t1", "owner": "pc/a", "version": 1});
    let mut renew = held.clone();
    renew["ttl_seconds"] = json!(60);
    for (name, args, reply, expected) in [
        (
            "task_renew",
            renew,
            r#"{"extended":true,"lease_until":4102444800}"#,
            json!({"renewed": true, "lease_until": 4102444800_i64, "notes": null}),
        ),
        (
            "task_done",
            held,
            r#"{"finished":true}"#,
            json!({"state": "done", "notes": null}),
        ),
    ] {
        for failure in [
            HANGS_UP.to_owned(),
            line(r#"{"error":"bad request"}"#),
            FROZEN.into(),
        ] {
            let frozen = failure == FROZEN;
            let (addr, seen) = scripted(vec![vec![line(reply), failure]]).await;
            let mut m = McpServer::connect(addr).await.unwrap();
            let said = if frozen {
                call_timed(&mut m, &seen, name, args.clone(), Duration::from_secs(5)).await
            } else {
                call(&mut m, name, args.clone()).await
            };
            let said: Value = serde_json::from_str(&said.unwrap()).unwrap();
            assert_eq!(said, expected, "{name}");
            assert_eq!(ops(&seen).last().unwrap(), "list_notes", "{name}");
        }
    }
}

/// The refusal is the server's answer: a failed or silent read after it changes neither that
/// nor the words, and claims no write.
#[tokio::test]
async fn a_refusal_stays_as_it_was_when_the_task_cannot_be_read() {
    let args = json!({"id": "t1", "owner": "pc/a", "version": 1});
    for failure in [HANGS_UP.to_owned(), FROZEN.into()] {
        let frozen = failure == FROZEN;
        let (addr, seen) = scripted(vec![vec![line(r#"{"finished":false}"#), failure]]).await;
        let mut m = McpServer::connect(addr).await.unwrap();
        let said = if frozen {
            call_timed(
                &mut m,
                &seen,
                "task_done",
                args.clone(),
                Duration::from_secs(5),
            )
            .await
        } else {
            call(&mut m, "task_done", args.clone()).await
        };
        assert_eq!(
            said.unwrap_err(),
            "pc/a holds no live claim on t1 at version 1; it expired, was taken over, or is already final"
        );
        assert_eq!(ops(&seen), ["finish_task", "get_task"]);
    }
}

/// The close has arrived, but the runtime has not been told: no task has waited since.
#[tokio::test]
async fn a_close_that_the_runtime_has_not_heard_of_yet_is_seen_before_a_write() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (close, closing) = std::sync::mpsc::channel::<()>();
    let (closed, is_closed) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let answer = |reply: &str| {
            let (socket, _) = listener.accept().unwrap();
            let mut socket = std::io::BufReader::new(socket);
            let mut request = String::new();
            std::io::BufRead::read_line(&mut socket, &mut request).unwrap();
            std::io::Write::write_all(socket.get_mut(), line(reply).as_bytes()).unwrap();
            socket
        };
        let first = answer(NOTE);
        closing.recv().unwrap();
        drop(first);
        closed.send(()).unwrap();
        answer(r#"{"released":true}"#);
    });
    let mut m = McpServer::connect(addr).await.unwrap();
    assert!(read_note(&mut m).await.unwrap().contains("hello"));
    close.send(()).unwrap();
    is_closed.recv().unwrap();
    // Blocks on purpose, so that the runtime does not look at its connections.
    std::thread::sleep(Duration::from_millis(50));
    let finish = json!({"id": "t1", "owner": "pc/a", "version": 1});
    let said = call(&mut m, "task_release", finish).await.unwrap();
    assert!(said.contains("open"), "{said}");
    server.join().unwrap();
}

/// There is no address to connect to again, so the call meets the closed connection itself.
#[tokio::test]
async fn a_wrapped_connection_that_the_server_closed_is_still_written_on() {
    let (addr, _) = scripted(vec![vec![line(NOTE), CLOSES.into()]]).await;
    let mut m = McpServer::new(Client::connect(addr).await.unwrap());
    assert!(read_note(&mut m).await.unwrap().contains("hello"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let finish = json!({"id": "t1", "owner": "pc/a", "version": 1});
    let said = call(&mut m, "task_release", finish).await.unwrap_err();
    assert!(said.contains("may have gone through"), "{said}");
}
