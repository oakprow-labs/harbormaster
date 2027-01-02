//! A client that sends many requests and reads no reply costs the server little
//! memory (SECURITY.md, "What is in scope"). The server reads the next request of
//! a connection only after it has sent the reply.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

/// The note is sent back whole in every reply.
const NOTE_BYTES: usize = 100_000;
/// Never send more: a faulty server would hold about 500 MB of replies.
const MAX_REQUESTS: usize = 5_000;
/// Wide room over the peak at the start, so a busy machine does not trip it.
const GROWTH_LIMIT: u64 = 64 * 1024 * 1024;
/// The longest any wait may take.
const WAIT_LIMIT: Duration = Duration::from_secs(120);

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server(Child);

impl Server {
    fn kill_and_wait(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.kill_and_wait();
    }
}

/// Starts the real binary in its own folder on port 0 and returns its address.
fn start(folder: &Folder) -> (Server, SocketAddr) {
    let url = format!("turso://{}", folder.0.join("crew.db").display());
    let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
        .args([&url, "127.0.0.1:0"])
        .env("HARBORMASTER_CHECKPOINT_SECS", "3600")
        .stderr(Stdio::piped())
        .spawn()
        .expect("start harbormaster");
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => {
                    let _ = tx.send(None);
                    return;
                }
                Ok(_) if line.starts_with("harbormaster listening on ") => {
                    let addr = line.trim().rsplit(' ').next().unwrap().to_owned();
                    let _ = tx.send(Some(addr));
                    return;
                }
                Ok(_) => {}
            }
        }
    });
    let server = Server(child);
    let addr = match rx.recv_timeout(WAIT_LIMIT) {
        Ok(Some(addr)) => addr.parse().unwrap(),
        Ok(None) => panic!("the server ended before it listened"),
        Err(_) => panic!("the server did not listen within {WAIT_LIMIT:?}"),
    };
    (server, addr)
}

/// The peak resident memory of `pid` in bytes.
fn peak_bytes(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap_or_else(|e| panic!("cannot read the peak of server {pid}: {e}"));
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kb: u64 = rest.split_whitespace().next().unwrap().parse().unwrap();
            return kb * 1024;
        }
    }
    panic!("VmHWM is missing from /proc/{pid}/status");
}

fn check_peak(server: &mut Server, pid: u32, baseline: u64, sent: usize) -> u64 {
    let peak = peak_bytes(pid);
    let growth = peak.saturating_sub(baseline);
    if growth > GROWTH_LIMIT {
        server.kill_and_wait();
        panic!(
            "the server's peak grew by {growth} bytes over its baseline of {baseline} \
             (peak {peak}) after {sent} requests, more than {GROWTH_LIMIT}"
        );
    }
    peak
}

fn connect(addr: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect_timeout(&addr, WAIT_LIMIT)
        .unwrap_or_else(|e| panic!("cannot connect to {addr}: {e}"));
    stream.set_read_timeout(Some(WAIT_LIMIT)).unwrap();
    stream.set_write_timeout(Some(WAIT_LIMIT)).unwrap();
    stream
}

fn insert_note(addr: SocketAddr) {
    let stream = connect(addr);
    let mut reader = BufReader::new(stream);
    let note = json!({
        "op": "insert_note",
        "id": "n",
        "ts": 1,
        "author": "a",
        "kind": "k",
        "body": "a".repeat(NOTE_BYTES),
    });
    reader
        .get_mut()
        .write_all(format!("{note}\n").as_bytes())
        .unwrap();
    let mut reply = String::new();
    reader.read_line(&mut reply).unwrap();
    assert_eq!(reply.trim(), r#"{"ok":true}"#);
}

#[test]
fn many_unread_replies_cost_the_server_little_memory() {
    let folder = Folder(std::env::temp_dir().join(format!(
        "harbormaster-pipeline-memory-{}",
        std::process::id()
    )));
    std::fs::create_dir_all(&folder.0).unwrap();
    let (mut server, addr) = start(&folder);
    insert_note(addr);
    let pid = server.0.id();
    let baseline = peak_bytes(pid);

    let writer = connect(addr);
    writer
        .set_write_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let request = format!("{}\n", json!({"op": "get_note", "id": "n"}));
    // The replies below are left unread, so first check that get_note really
    // sends the whole note back: the memory bound assumes replies this size.
    let mut writer = BufReader::new(writer);
    writer.get_mut().write_all(request.as_bytes()).unwrap();
    let mut first_reply = String::new();
    writer
        .read_line(&mut first_reply)
        .unwrap_or_else(|e| panic!("the first get_note reply was not received: {e}"));
    let first_reply: serde_json::Value = serde_json::from_str(&first_reply)
        .unwrap_or_else(|e| panic!("the first get_note reply was {first_reply:?}: {e}"));
    assert_eq!(
        first_reply["note"]["body"].as_str().map(str::len),
        Some(NOTE_BYTES),
        "get_note did not return the whole note"
    );
    let mut sent = 1;
    while sent < MAX_REQUESTS {
        match writer.get_mut().write_all(request.as_bytes()) {
            Ok(()) => {
                sent += 1;
                check_peak(&mut server, pid, baseline, sent);
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
            Err(e) => {
                server.kill_and_wait();
                panic!("a write failed after {sent} requests: {e}");
            }
        }
    }

    // Wait until the peak stops changing, checking the bound all the while.
    let deadline = Instant::now() + WAIT_LIMIT;
    let mut peak = check_peak(&mut server, pid, baseline, sent);
    let mut unchanged_since = Instant::now();
    loop {
        if Instant::now() >= deadline {
            server.kill_and_wait();
            panic!(
                "the server's peak did not stop changing within {WAIT_LIMIT:?}: \
                 baseline {baseline}, peak {peak}, {sent} requests"
            );
        }
        thread::sleep(Duration::from_millis(50));
        let next = check_peak(&mut server, pid, baseline, sent);
        if next != peak {
            peak = next;
            unchanged_since = Instant::now();
        } else if unchanged_since.elapsed() >= Duration::from_secs(5) {
            break;
        }
    }

    // The slow reader is still connected while another connection is served.
    let other = connect(addr);
    let mut other = BufReader::new(other);
    other
        .get_mut()
        .write_all(b"{\"op\":\"count_notes\"}\n")
        .unwrap();
    let mut reply = String::new();
    other
        .read_line(&mut reply)
        .unwrap_or_else(|e| panic!("the second connection was not answered: {e}"));
    let reply: serde_json::Value = serde_json::from_str(&reply)
        .unwrap_or_else(|e| panic!("the second connection gave {reply:?}: {e}"));
    assert_eq!(reply["count"], 1, "{reply}");

    println!(
        "pipeline memory: sent {sent} requests, baseline {baseline} bytes, peak {peak} bytes, \
         growth {} bytes",
        peak.saturating_sub(baseline)
    );
}
