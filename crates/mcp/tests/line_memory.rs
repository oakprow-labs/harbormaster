#![cfg(target_os = "linux")]

//! `docs/USAGE.md` and ADR 0035 (Edit 2026-12-29) promise that a line to
//! `harbormaster-mcp` may be at most 1 MiB, and the comment on `read_line` in
//! `crates/mcp/src/lib.rs` promises that at most that much of a longer line is kept.
//! `SECURITY.md` counts a request that uses far more memory than its size explains as
//! in scope. This sends 200 MiB without a newline to the real binary and checks that
//! its peak resident memory (VmHWM) grew far less than that, while the error and the
//! next reply still come.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{Value, json};

/// How long a reply may take on a busy or slow machine.
const WAIT: Duration = Duration::from_secs(60);
/// How long a write to the child may go without accepting another piece.
const WRITE_WAIT: Duration = Duration::from_secs(5);
/// What is sent before the newline, far over the 1 MiB line limit.
const SENT_BYTES: usize = 200 * 1024 * 1024;
const CHUNK_BYTES: usize = 64 * 1024;
/// Wide room above what a reader that keeps at most 1 MiB needs, and far below the
/// 200 MiB that a reader gathering the whole line would hold.
const MAX_GROWTH_KIB: u64 = 32 * 1024;

enum WriteJob {
    Bytes(Vec<u8>),
    Repeat {
        byte: u8,
        bytes: usize,
        chunk: usize,
    },
}

enum WriteEvent {
    Progress,
    Done(std::io::Result<()>),
}

struct Mcp {
    child: Child,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    jobs: Option<mpsc::Sender<WriteJob>>,
    events: Receiver<WriteEvent>,
}

impl Mcp {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn write(&mut self, job: WriteJob) {
        self.jobs
            .as_ref()
            .expect("writer stopped")
            .send(job)
            .expect("writer stopped");
        loop {
            match self.events.recv_timeout(WRITE_WAIT) {
                Ok(WriteEvent::Progress) => {}
                Ok(WriteEvent::Done(Ok(()))) => return,
                Ok(WriteEvent::Done(Err(e))) => panic!("writing to harbormaster-mcp failed: {e}"),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    panic!("harbormaster-mcp made no progress reading stdin")
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("harbormaster-mcp writer stopped")
                }
            }
        }
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.jobs.take();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn vm_hwm_kib(pid: u32) -> u64 {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let line = status
        .lines()
        .find(|line| line.starts_with("VmHWM:"))
        .unwrap_or_else(|| panic!("no VmHWM for process {pid}"));
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

fn start_mcp() -> (Mcp, Receiver<String>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster-mcp"))
        .arg("127.0.0.1:0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in stdout.lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let (jobs_tx, jobs_rx) = mpsc::channel::<WriteJob>();
    let (events_tx, events_rx) = mpsc::channel::<WriteEvent>();
    let writer = std::thread::spawn(move || {
        let mut stdin = stdin;
        while let Ok(job) = jobs_rx.recv() {
            let result = match job {
                WriteJob::Bytes(bytes) => {
                    let _ = events_tx.send(WriteEvent::Progress);
                    stdin.write_all(&bytes).and_then(|()| stdin.flush())
                }
                WriteJob::Repeat { byte, bytes, chunk } => {
                    let block = vec![byte; chunk];
                    let mut sent = 0;
                    let mut result = Ok(());
                    while sent < bytes {
                        let take = (bytes - sent).min(chunk);
                        if let Err(e) = stdin.write_all(&block[..take]) {
                            result = Err(e);
                            break;
                        }
                        sent += take;
                        if events_tx.send(WriteEvent::Progress).is_err() {
                            break;
                        }
                    }
                    result.and_then(|()| stdin.flush())
                }
            };
            let failed = result.is_err();
            if events_tx.send(WriteEvent::Done(result)).is_err() || failed {
                break;
            }
        }
    });
    let mcp = Mcp {
        child,
        reader: Some(reader),
        writer: Some(writer),
        jobs: Some(jobs_tx),
        events: events_rx,
    };
    (mcp, rx)
}

fn recv_reply(replies: &Receiver<String>) -> Value {
    let line = replies.recv_timeout(WAIT).expect("no reply in time");
    serde_json::from_str(&line).unwrap()
}

/// A line far over the limit is skipped without keeping it, and the next line is
/// served.
///
/// Promised by `docs/USAGE.md`, ADR 0035 (a line may be at most 1 MiB), and the
/// comment on `read_line` in `crates/mcp/src/lib.rs` (at most `MAX_LINE_BYTES` is
/// kept). A reader that gathered the whole line before refusing it would fail the
/// memory bound here.
#[test]
fn a_huge_line_without_a_newline_does_not_keep_its_bytes_in_memory() {
    let (mut mcp, replies) = start_mcp();

    // A normal request first, so the baseline includes the started program.
    mcp.write(WriteJob::Bytes(
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n".to_vec(),
    ));
    let reply = recv_reply(&replies);
    assert_eq!(reply, json!({"jsonrpc":"2.0","id":1,"result":{}}));

    let before = vm_hwm_kib(mcp.pid());

    mcp.write(WriteJob::Repeat {
        byte: b'a',
        bytes: SENT_BYTES,
        chunk: CHUNK_BYTES,
    });
    mcp.write(WriteJob::Bytes(
        b"\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n".to_vec(),
    ));

    let error = recv_reply(&replies);
    assert_eq!(error["id"], Value::Null, "{error}");
    assert_eq!(error["error"]["code"], -32700, "{error}");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|said| said.contains("line too long")),
        "{error}"
    );

    let next = recv_reply(&replies);
    assert_eq!(next, json!({"jsonrpc":"2.0","id":2,"result":{}}));

    let after = vm_hwm_kib(mcp.pid());
    let growth = after.saturating_sub(before);
    eprintln!(
        "harbormaster-mcp: VmHWM {before} KiB before, {after} KiB after, grew {growth} KiB \
         while {SENT_BYTES} bytes were sent"
    );
    assert!(
        growth < MAX_GROWTH_KIB,
        "VmHWM grew by {growth} KiB (from {before} to {after}) after {SENT_BYTES} bytes"
    );
}
