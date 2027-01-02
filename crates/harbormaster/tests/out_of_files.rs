//! A server that runs out of file descriptors goes on serving and accepts again.
#![cfg(unix)]

mod hang;

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const SERVER: &str = env!("CARGO_BIN_EXE_harbormaster");
const LIMIT: Duration = Duration::from_secs(60);
/// Low enough that a few idle connections use up the server's descriptors,
/// high enough for it to start.
const OPEN_FILES: u32 = 40;
/// More than [`OPEN_FILES`], so the server runs out of descriptors even if it holds
/// nothing but standard input, standard output, standard error and its listener;
/// below its accept backlog, so connecting never waits for the accept loop.
const IDLE_MAX: usize = 48;
/// The server must survive more than one failed accept while the idle
/// connections stay open: the task asks for a sustained out-of-files state,
/// and a server that gives up on the second consecutive error must fail.
const FAILURES: usize = 3;

struct Server {
    child: Child,
    reader: Option<JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

struct Running {
    server: Server,
    addr: SocketAddr,
    lines: Receiver<String>,
    said: Vec<String>,
}

impl Running {
    fn start() -> Self {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(format!(
                "ulimit -n {OPEN_FILES} || exit 1; exec \"$0\" \"$1\" 127.0.0.1:0"
            ))
            .args([SERVER, "turso://:memory:"])
            .stdin(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("start sh");
        let stderr = child.stderr.take().unwrap();
        let (tx, lines) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut running = Self {
            server: Server {
                child,
                reader: Some(reader),
            },
            addr: "127.0.0.1:0".parse().unwrap(),
            lines,
            said: Vec::new(),
        };
        let deadline = Instant::now() + LIMIT;
        loop {
            let line = running.next(deadline, "listen");
            if let Some(address) = line.strip_prefix("harbormaster listening on ") {
                running.addr = address
                    .parse()
                    .unwrap_or_else(|e| panic!("bad address in {line:?}: {e}"));
                return running;
            }
        }
    }

    fn next(&mut self, deadline: Instant, what: &str) -> String {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match self.lines.recv_timeout(remaining) {
            Ok(line) => {
                self.said.push(line.clone());
                line
            }
            Err(e) => panic!(
                "the server did not {what} ({e}); it said: {:?}\n{}",
                self.said,
                hang::report(self.server.child.id())
            ),
        }
    }
}

fn connect(addr: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect_timeout(&addr, LIMIT)
        .unwrap_or_else(|e| panic!("connect to {addr}: {e}"));
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    stream.set_write_timeout(Some(LIMIT)).unwrap();
    stream
}

fn ask(mut stream: &TcpStream, request: &Value) -> Value {
    writeln!(stream, "{request}").expect("write request");
    let mut line = String::new();
    BufReader::new(stream)
        .read_line(&mut line)
        .expect("read reply");
    serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad reply {line:?}: {e}"))
}

/// SECURITY.md, "Known limits": a peer that may connect can use up the server's
/// resources. server.rs logs `accept failed` and tries again (ADR 0013).
#[test]
fn a_server_that_runs_out_of_files_keeps_serving_and_accepts_again() {
    let mut running = Running::start();
    let addr = running.addr;

    // The first connection is accepted before the idle ones, so it stays usable
    // while the server has no descriptor left to accept another.
    let first = connect(addr);

    let mut idle = Vec::new();
    let mut failures = 0usize;
    for _ in 0..IDLE_MAX {
        idle.push(connect(addr));
        while let Ok(line) = running.lines.try_recv() {
            if line.contains("accept failed") {
                failures += 1;
            }
            running.said.push(line);
        }
        if failures > 0 {
            break;
        }
    }
    let deadline = Instant::now() + LIMIT;
    while failures < FAILURES {
        let line = running.next(deadline, "report accept failures");
        if line.contains("accept failed") {
            failures += 1;
        }
    }

    let note = json!({
        "op": "insert_note",
        "id": "out-of-files",
        "ts": 1,
        "author": "test",
        "kind": "observation",
        "body": "written while out of files"
    });
    let reply = ask(&first, &note);
    assert_eq!(reply["ok"], true, "{reply}");

    drop(idle);

    let fresh = connect(addr);
    let seen = ask(&fresh, &json!({"op": "get_note", "id": "out-of-files"}));
    assert_eq!(seen["note"]["body"], "written while out of files", "{seen}");
    let exited = running.server.child.try_wait().unwrap();
    assert!(
        exited.is_none(),
        "the server exited ({exited:?}); it said: {:?}",
        running.said
    );
}
