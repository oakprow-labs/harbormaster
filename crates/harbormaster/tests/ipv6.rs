//! The real binary on IPv6 loopback `[::1]:0`: a claim over a socket, the
//! commands against `[::1]:port`, and an allowlist with an IPv6 peer.
//!
//! Promised by docs/RUNBOOK.md section 2 (a private address, also the IPv6
//! equivalents, and peers outside the allowlist closed with no reply) and
//! docs/USAGE.md (`HARBORMASTER_ALLOW` is a list of private ranges, and the
//! commands talk to the running server).

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const PROGRAM: &str = env!("CARGO_BIN_EXE_harbormaster");
/// Every wait in this file is bounded by this, so a slow machine only makes a
/// test slower, never stuck.
const LIMIT: Duration = Duration::from_secs(60);

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A temporary directory that goes away with the test, also when it fails.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("hm-ipv6-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Stops a child and reaps it within a time limit.
fn stop(child: &mut Child) {
    let _ = child.kill();
    let deadline = Instant::now() + LIMIT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                return;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// Waits for a child that is expected to end by itself, with a time limit.
fn wait_limited(child: &mut Child) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + LIMIT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Err(_) => {
                stop(child);
                return None;
            }
            Ok(None) if Instant::now() >= deadline => {
                stop(child);
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// The running binary, killed and reaped when it goes out of scope.
struct Server {
    child: Child,
    addr: String,
    logs: Arc<Mutex<String>>,
}

impl Server {
    fn start(dir: &Dir, allow: Option<&str>) -> Self {
        let db = dir.file("crew.db");
        let mut cmd = Command::new(PROGRAM);
        cmd.args([&format!("turso://{db}"), "[::1]:0"])
            .env("HARBORMASTER_CHECKPOINT_SECS", "3600")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        match allow {
            Some(list) => {
                cmd.env("HARBORMASTER_ALLOW", list);
            }
            None => {
                cmd.env_remove("HARBORMASTER_ALLOW");
            }
        }
        let child = cmd.spawn().unwrap();
        let mut server = Self {
            child,
            addr: String::new(),
            logs: Arc::new(Mutex::new(String::new())),
        };
        let stderr = server.child.stderr.take().unwrap();
        let collected = Arc::clone(&server.logs);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let text = line.trim_end().to_owned();
                        if let Ok(mut log) = collected.lock() {
                            log.push_str(&text);
                            log.push('\n');
                        }
                        let _ = tx.send(text);
                    }
                }
            }
        });

        let deadline = Instant::now() + LIMIT;
        let addr = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                stop(&mut server.child);
                let said = server.logs.lock().unwrap().clone();
                panic!(
                    "the server did not listen within {} s; it said: {said:?}",
                    LIMIT.as_secs()
                );
            }
            match rx.recv_timeout(remaining) {
                Ok(line) => {
                    if let Some(addr) = line.strip_prefix("harbormaster listening on ") {
                        break addr.trim().to_owned();
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let status = wait_limited(&mut server.child);
                    let said = server.logs.lock().unwrap().clone();
                    panic!("the server exited ({status:?}) without listening; it said: {said:?}");
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    stop(&mut server.child);
                    let said = server.logs.lock().unwrap().clone();
                    panic!(
                        "the server did not listen within {} s; it said: {said:?}",
                        LIMIT.as_secs()
                    );
                }
            }
        };
        assert!(addr.starts_with("[::1]:"), "server listened on {addr}");
        server.addr = addr;
        server
    }

    /// True when the server stays running for a short bounded observation, so an
    /// exit just after it refused a peer is seen and not missed by one immediate
    /// check.
    fn is_running(&mut self) -> bool {
        let deadline = Instant::now() + Duration::from_millis(250);
        loop {
            match self.child.try_wait() {
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(None) => return true,
                Ok(Some(_)) | Err(_) => return false,
            }
        }
    }

    fn said(&self) -> String {
        self.logs.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        stop(&mut self.child);
    }
}

struct Conn(BufReader<TcpStream>);

impl Conn {
    fn open(addr: &str) -> Self {
        let addr: SocketAddr = addr.parse().unwrap();
        let socket = TcpStream::connect_timeout(&addr, LIMIT)
            .unwrap_or_else(|e| panic!("cannot connect to {addr}: {e}"));
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        socket.set_write_timeout(Some(LIMIT)).unwrap();
        Self(BufReader::new(socket))
    }

    fn ask(&mut self, request: &Value) -> Value {
        let line = format!("{request}\n");
        self.0
            .get_mut()
            .write_all(line.as_bytes())
            .expect("send request");
        let mut reply = String::new();
        let n = self.0.read_line(&mut reply).expect("read reply");
        assert!(n > 0, "the server closed the connection without a reply");
        serde_json::from_str(&reply).unwrap_or_else(|e| panic!("bad reply {reply:?}: {e}"))
    }
}

struct Ran {
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
}

/// Runs one of the binary's commands, killing it if it takes longer than the limit.
fn run(args: &[&str]) -> Ran {
    let mut child = Command::new(PROGRAM)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let out_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut stdout = stdout;
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let err_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut stderr = stderr;
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let deadline = Instant::now() + LIMIT;
    let status = loop {
        match child.try_wait().unwrap() {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                stop(&mut child);
                panic!(
                    "harbormaster {args:?} did not finish within {} s",
                    LIMIT.as_secs()
                );
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let stdout = String::from_utf8_lossy(&out_reader.join().unwrap()).into_owned();
    let stderr = String::from_utf8_lossy(&err_reader.join().unwrap()).into_owned();
    Ran {
        status,
        stdout,
        stderr,
    }
}

fn succeeds(args: &[&str]) -> Ran {
    let out = run(args);
    assert!(
        out.status.success(),
        "harbormaster {args:?} exited {:?}: {}",
        out.status.code(),
        out.stderr
    );
    out
}

/// docs/RUNBOOK.md section 2: the hub's own address is a private address, also
/// its IPv6 equivalent, and sessions on the hub reach it. docs/USAGE.md
/// "Talk to it" and "Back up": a claim over the socket, then backup and restore.
#[test]
fn the_binary_on_ipv6_loopback_claims_and_backs_up_a_task() {
    let dir = Dir::new("claim-backup");
    let server = Server::start(&dir, None);

    let mut c = Conn::open(&server.addr);
    assert_eq!(
        c.ask(&json!({"op":"insert_task","id":"t1","title":"fix it"})),
        json!({"ok":true})
    );
    let claim = c.ask(&json!({
        "op":"claim_task","id":"t1","owner":"ann","expected_version":0
    }));
    assert_eq!(claim["claimed"], true, "{claim}");

    let file = dir.file("board.backup");
    let backed_up = succeeds(&["backup", &server.addr, &file]);
    assert_eq!(
        backed_up.stdout,
        format!("backed up 1 tasks and 0 notes to {file}\n")
    );
    assert_eq!(backed_up.stderr, "");

    let restored = succeeds(&["restore", &file, "turso://:memory:"]);
    assert_eq!(restored.stdout, "restored 1 tasks and 0 notes\n");
    assert_eq!(restored.stderr, "");
}

/// docs/USAGE.md "A limit on the claims of a repo": `set-repo-limit` and
/// `list-repos` talk to the running server, here on the IPv6 loopback address
/// from docs/RUNBOOK.md section 2.
#[test]
fn the_repo_limit_commands_reach_an_ipv6_loopback_server() {
    let dir = Dir::new("repo-limit");
    let server = Server::start(&dir, None);

    let set = succeeds(&["set-repo-limit", &server.addr, "web", "2"]);
    assert_eq!(set.stdout, "web has a limit of 2\n");
    assert_eq!(set.stderr, "");

    let list = succeeds(&["list-repos", &server.addr]);
    assert_eq!(list.stdout, "web limit 2 claimed 0\n");
    assert_eq!(list.stderr, "");
}

/// docs/USAGE.md "Run the server": `HARBORMASTER_ALLOW` is a list of private
/// CIDR ranges; docs/RUNBOOK.md section 2: the hub's own address is listed and
/// served. `::1/128` is the IPv6 loopback range from docs/RUNBOOK.md. The
/// IPv4 entry keeps the list closed, so `::1` is served only if the IPv6 entry
/// is parsed and applied.
#[test]
fn an_ipv6_allowlist_entry_serves_its_peer() {
    let dir = Dir::new("allow-ipv6");
    let server = Server::start(&dir, Some("::1/128,127.0.0.0/8"));

    let mut c = Conn::open(&server.addr);
    assert_eq!(c.ask(&json!({"op":"count_notes"})), json!({"count":0}));
}

/// docs/RUNBOOK.md section 2: an address not on the list is "closed with no
/// reply"; docs/USAGE.md "Run the server": `HARBORMASTER_ALLOW` names the
/// private ranges that may connect, so `127.0.0.0/8` does not name `::1`.
#[test]
fn an_ipv4_allowlist_entry_closes_the_ipv6_peer_without_a_reply() {
    let dir = Dir::new("deny-ipv6");
    let mut server = Server::start(&dir, Some("127.0.0.0/8"));

    let addr: SocketAddr = server.addr.parse().unwrap();
    let mut socket = TcpStream::connect_timeout(&addr, LIMIT)
        .unwrap_or_else(|e| panic!("cannot connect to {addr}: {e}"));
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    socket.set_write_timeout(Some(LIMIT)).unwrap();

    let wrote = socket.write_all(b"{\"op\":\"count_notes\"}\n");
    if let Err(e) = wrote {
        assert!(
            !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
            "sending to {addr} timed out: {e}"
        );
    } else {
        let mut reply = [0u8; 256];
        loop {
            match socket.read(&mut reply) {
                Ok(0) => break,
                Ok(n) => panic!(
                    "the peer outside the allowlist got a reply: {:?}",
                    String::from_utf8_lossy(&reply[..n])
                ),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    panic!("the connection stayed open without closing or replying")
                }
                Err(_) => break,
            }
        }
    }
    assert!(
        server.is_running(),
        "the server stopped after refusing a peer: {}",
        server.said()
    );
}
