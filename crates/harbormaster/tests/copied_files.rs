//! Copying the Turso files as docs/RUNBOOK.md, "Turso files", describes: after a
//! stop that exits 0 the database file alone is copied; after a kill the database,
//! its -wal file and its .db-log file are copied together, those that exist.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const LIMIT: Duration = Duration::from_secs(60);
/// Keeps the scheduled checkpoint from moving recent writes into the database file.
const CHECKPOINT_OFF: &str = "3600";
const NOTES: usize = 40;
const TASKS: usize = 4;

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A temporary folder of its own, removed also when the test fails.
struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "harbormaster-copied-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn db(&self) -> PathBuf {
        self.path("crew.db")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Sends SIGKILL and waits at most `LIMIT` for the process to end.
fn kill_with_limit(child: &mut Child) -> bool {
    let _ = child.kill();
    let deadline = Instant::now() + LIMIT;
    loop {
        if child.try_wait().map(|s| s.is_some()).unwrap_or(true) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Server {
    child: Child,
    addr: String,
    log: Arc<Mutex<String>>,
    reader: Option<JoinHandle<()>>,
}

impl Server {
    fn try_start(url: &str) -> Result<Self, String> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
            .args([url, "127.0.0.1:0"])
            .env("HARBORMASTER_CHECKPOINT_SECS", CHECKPOINT_OFF)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start harbormaster");
        let stderr = child.stderr.take().unwrap();
        let log = Arc::new(Mutex::new(String::new()));
        let (lines, heard) = mpsc::channel::<String>();
        let collected = Arc::clone(&log);
        let reader = std::thread::spawn(move || {
            let mut stderr = BufReader::new(stderr);
            loop {
                let mut line = String::new();
                match stderr.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        collected.lock().unwrap().push_str(&line);
                        let _ = lines.send(line);
                    }
                }
            }
        });

        let deadline = Instant::now() + LIMIT;
        let mut addr = None;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match heard.recv_timeout(left) {
                Ok(line) if line.contains("listening") => {
                    addr = Some(line.trim().rsplit(' ').next().unwrap().to_owned());
                    break;
                }
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }

        match addr {
            Some(addr) => Ok(Self {
                child,
                addr,
                log,
                reader: Some(reader),
            }),
            None => {
                let said = log.lock().unwrap().clone();
                let exited = kill_with_limit(&mut child);
                if exited {
                    let _ = reader.join();
                }
                Err(said)
            }
        }
    }

    fn start(url: &str) -> Self {
        match Self::try_start(url) {
            Ok(server) => server,
            Err(said) => panic!("the server did not start: {said}"),
        }
    }

    fn log(&self) -> String {
        self.log.lock().unwrap().clone()
    }

    fn wait_exit(&mut self) -> Option<ExitStatus> {
        let deadline = Instant::now() + LIMIT;
        loop {
            match self.child.try_wait().unwrap() {
                Some(status) => return Some(status),
                None if Instant::now() >= deadline => return None,
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    /// Stops the server as `systemctl stop` does, with SIGTERM, and waits for its exit.
    fn stop_term(&mut self) -> ExitStatus {
        let pid = self.child.id().to_string();
        let sent = Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .expect("run kill");
        assert!(sent.success(), "kill -TERM {pid} failed: {sent}");
        match self.wait_exit() {
            Some(status) => status,
            None => {
                let _ = kill_with_limit(&mut self.child);
                panic!(
                    "the server did not stop within {LIMIT:?}. It said: {}",
                    self.log()
                );
            }
        }
    }

    fn kill9(&mut self) -> ExitStatus {
        let _ = self.child.kill();
        match self.wait_exit() {
            Some(status) => status,
            None => panic!(
                "the server did not end after SIGKILL within {LIMIT:?}. It said: {}",
                self.log()
            ),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let mut exited = self.child.try_wait().ok().flatten().is_some();
        if !exited {
            exited = kill_with_limit(&mut self.child);
        }
        if exited && let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

struct Client {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl Client {
    fn open(addr: &str) -> Self {
        let stream = TcpStream::connect(addr).unwrap_or_else(|e| panic!("connect to {addr}: {e}"));
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        stream.set_write_timeout(Some(LIMIT)).unwrap();
        let reader = stream.try_clone().unwrap();
        Self {
            reader: BufReader::new(reader),
            writer: stream,
        }
    }

    fn ask(&mut self, request: &Value) -> Value {
        writeln!(self.writer, "{request}").unwrap();
        let mut line = String::new();
        let read = self.reader.read_line(&mut line).unwrap();
        assert!(read > 0, "the server closed the connection after {request}");
        serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("bad reply to {request}: {e}: {line:?}"))
    }
}

/// Every write the first server acknowledged.
struct Board {
    notes: Vec<(String, String)>,
    tasks: Vec<(String, String)>,
    claimed: String,
    owner: String,
}

impl Board {
    fn write(addr: &str) -> Self {
        let mut client = Client::open(addr);
        let mut notes = Vec::new();
        for i in 0..NOTES {
            let id = format!("n{i}");
            let body = format!("note {i} {}", "x".repeat(512));
            let request = json!({
                "op": "insert_note",
                "id": id,
                "ts": i,
                "author": "writer",
                "kind": "observation",
                "body": body,
            });
            let reply = client.ask(&request);
            assert_eq!(reply, json!({"ok": true}), "insert_note {id}: {reply}");
            notes.push((id, body));
        }
        let mut tasks = Vec::new();
        for i in 0..TASKS {
            let id = format!("t{i}");
            let title = format!("work {i}");
            let request = json!({
                "op": "create_task",
                "id": id,
                "title": title,
                "created_by": "lead",
            });
            let reply = client.ask(&request);
            assert_eq!(reply["created"], true, "create_task {id}: {reply}");
            tasks.push((id, title));
        }
        let claimed = "t0".to_owned();
        let owner = "ann".to_owned();
        let request = json!({
            "op": "claim_task",
            "id": claimed,
            "owner": owner,
            "expected_version": 0,
        });
        let reply = client.ask(&request);
        assert_eq!(reply["claimed"], true, "claim_task {claimed}: {reply}");
        Self {
            notes,
            tasks,
            claimed,
            owner,
        }
    }

    /// What the server on `addr` does not hold from this board.
    fn missing(&self, addr: &str) -> Vec<String> {
        let mut client = Client::open(addr);
        let mut missing = Vec::new();
        for (id, body) in &self.notes {
            let reply = client.ask(&json!({"op": "get_note", "id": id}));
            let note = &reply["note"];
            if note.is_null() {
                missing.push(format!("note {id}"));
            } else if note["body"] != body.as_str() {
                missing.push(format!("note {id} body"));
            }
        }
        let count = client.ask(&json!({"op": "count_notes"}))["count"]
            .as_u64()
            .unwrap_or(u64::MAX);
        if count != self.notes.len() as u64 {
            missing.push(format!("note count {count}"));
        }
        for (id, title) in &self.tasks {
            let reply = client.ask(&json!({"op": "get_task", "id": id}));
            let task = &reply["task"];
            if task.is_null() {
                missing.push(format!("task {id}"));
            } else if task["title"] != title.as_str() {
                missing.push(format!("task {id} title"));
            }
        }
        let reply = client.ask(&json!({"op": "get_task", "id": &self.claimed}));
        let task = &reply["task"];
        if task["state"] != "claimed"
            || task["owner"] != self.owner.as_str()
            || task["version"] != 1
        {
            missing.push(format!("claim of {}: {task}", self.claimed));
        }
        missing
    }

    fn assert_all(&self, addr: &str) {
        let missing = self.missing(addr);
        assert!(
            missing.is_empty(),
            "acknowledged writes missing from the copy: {missing:?}"
        );
    }
}

fn url(folder: &Folder, mvcc: bool) -> String {
    let path = folder.db();
    let option = if mvcc { "?mvcc" } else { "" };
    format!("turso://{}{option}", path.display())
}

fn copy_file(from: &Folder, to: &Folder, name: &str) {
    std::fs::copy(from.path(name), to.path(name)).unwrap();
}

fn copy_db(from: &Folder, to: &Folder) {
    copy_file(from, to, "crew.db");
}

/// Copies the database and the logs the runbook names, those that exist.
fn copy_killed(from: &Folder, to: &Folder, mvcc: bool) -> Vec<String> {
    let mut copied = Vec::new();
    for name in ["crew.db", "crew.db-wal", "crew.db-log"] {
        if from.path(name).exists() {
            copy_file(from, to, name);
            copied.push(name.to_owned());
        }
    }
    assert!(copied.iter().any(|name| name == "crew.db"), "{copied:?}");
    assert!(
        copied.iter().any(|name| name == "crew.db-wal"),
        "the killed server left no -wal file to copy: {copied:?}"
    );
    if mvcc {
        assert!(
            copied.iter().any(|name| name == "crew.db-log"),
            "the killed MVCC server left no .db-log file to copy: {copied:?}"
        );
    }
    copied
}

fn clean_stop(mvcc: bool, tag: &str) {
    let source = Folder::new(&format!("{tag}-source"));
    let mut server = Server::start(&url(&source, mvcc));
    let board = Board::write(&server.addr);
    let status = server.stop_term();
    assert_eq!(
        status.code(),
        Some(0),
        "clean stop of {tag} ended with {status:?}: {}",
        server.log()
    );
    drop(server);

    let copy = Folder::new(&format!("{tag}-copy"));
    copy_db(&source, &copy);
    let mut restored = Server::start(&url(&copy, mvcc));
    board.assert_all(&restored.addr);
    let status = restored.stop_term();
    assert_eq!(
        status.code(),
        Some(0),
        "copy of {tag} did not stop cleanly: {status:?}: {}",
        restored.log()
    );
}

fn killed(mvcc: bool, tag: &str) {
    let source = Folder::new(&format!("{tag}-source"));
    let mut server = Server::start(&url(&source, mvcc));
    let board = Board::write(&server.addr);
    let status = server.kill9();
    assert_eq!(
        status.signal(),
        Some(9),
        "kill of {tag} ended with {status:?}: {}",
        server.log()
    );
    drop(server);

    let copy = Folder::new(&format!("{tag}-copy"));
    copy_killed(&source, &copy, mvcc);
    let mut restored = Server::start(&url(&copy, mvcc));
    board.assert_all(&restored.addr);
    let status = restored.stop_term();
    assert_eq!(
        status.code(),
        Some(0),
        "copy of {tag} did not stop cleanly: {status:?}: {}",
        restored.log()
    );
    drop(restored);

    // The runbook promises this case needs more than the database file. Check that it
    // does, so that the copy above tests something.
    let alone = Folder::new(&format!("{tag}-alone"));
    copy_db(&source, &alone);
    let missing = match Server::try_start(&url(&alone, mvcc)) {
        Ok(mut alone_server) => {
            let missing = board.missing(&alone_server.addr);
            let status = alone_server.stop_term();
            assert_eq!(
                status.code(),
                Some(0),
                "database file alone for {tag} did not stop cleanly: {status:?}: {}",
                alone_server.log()
            );
            missing
        }
        Err(said) => {
            eprintln!("the database file alone did not open for {tag}: {said}");
            vec![format!(
                "the server could not open the database file alone: {said}"
            )]
        }
    };
    assert!(
        !missing.is_empty(),
        "the database file alone held every acknowledged write for {tag}"
    );
}

#[test]
fn a_clean_stop_copied_database_holds_every_write_and_claim_plain() {
    clean_stop(false, "clean-plain");
}

#[test]
fn a_clean_stop_copied_database_holds_every_write_and_claim_mvcc() {
    clean_stop(true, "clean-mvcc");
}

#[test]
fn a_kill_copied_files_hold_every_write_and_claim_plain() {
    killed(false, "kill-plain");
}

#[test]
fn a_kill_copied_files_hold_every_write_and_claim_mvcc() {
    killed(true, "kill-mvcc");
}
