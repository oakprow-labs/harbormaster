//! docs/USAGE.md, "Run the server": a scheduled checkpoint that cannot be made is printed
//! to stderr and tried again at the next interval, and nothing is lost. The log file grows
//! until one succeeds. ADR 0089: searches that overlap without a gap make it fail.

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crewlog::{Note, Store, connect};
use serde_json::{Value, json};

const LIMIT: Duration = Duration::from_secs(60);
const SEARCHERS: usize = 6;
const FILL_NOTES: usize = 12;
const FILL_BODY_BYTES: usize = 1 << 20;
const WRITE_TRIES: usize = 4;
const WRITES_PER_TRY: usize = 4;
const SEARCH_KEYWORD: &str = "not in these notes";

struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let folder = std::env::temp_dir().join(format!(
            "harbormaster-failed-checkpoint-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn database(&self) -> PathBuf {
        self.0.join("crew.db")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ServerLog {
    lines: Mutex<Vec<String>>,
    changed: Condvar,
}

impl ServerLog {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            lines: Mutex::new(Vec::new()),
            changed: Condvar::new(),
        })
    }

    fn push(&self, line: String) {
        let mut lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        lines.push(line);
        self.changed.notify_all();
    }

    fn lines(&self) -> Vec<String> {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn wait_for<T>(&self, mut ready: impl FnMut(&[String]) -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + LIMIT;
        let mut lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(value) = ready(&lines) {
                return Some(value);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let (guard, _) = self
                .changed
                .wait_timeout(lines, left)
                .unwrap_or_else(PoisonError::into_inner);
            lines = guard;
        }
    }

    fn failures(&self, lines: &[String]) -> usize {
        lines
            .iter()
            .filter(|line| line.starts_with("harbormaster: checkpoint failed:"))
            .count()
    }

    fn wait_for_failures(&self, count: usize) -> bool {
        self.wait_for(|lines| (self.failures(lines) >= count).then_some(()))
            .is_some()
    }
}

struct Server {
    child: Option<Child>,
    addr: String,
    log: Arc<ServerLog>,
    reader: Option<JoinHandle<()>>,
}

impl Server {
    fn start(url: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
            .args([url, "127.0.0.1:0"])
            .env("HARBORMASTER_CHECKPOINT_SECS", "1")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let log = ServerLog::new();
        let reader_log = Arc::clone(&log);
        let reader = thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                match line {
                    Ok(line) => reader_log.push(line),
                    Err(_) => break,
                }
            }
        });
        let mut server = Self {
            child: Some(child),
            addr: String::new(),
            log: Arc::clone(&log),
            reader: Some(reader),
        };
        let addr = log.wait_for(|lines| {
            lines.iter().find_map(|line| {
                line.strip_prefix("harbormaster listening on ")
                    .map(|addr| addr.trim().to_owned())
            })
        });
        match addr {
            Some(addr) => {
                server.addr = addr;
                server
            }
            None => {
                let lines = server.log.lines();
                server.stop();
                panic!("the server did not listen; stderr: {lines:?}");
            }
        }
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Client {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl Client {
    fn open(addr: &str) -> std::io::Result<Self> {
        let stream = TcpStream::connect(addr)?;
        let limit = Some(LIMIT);
        stream.set_read_timeout(limit)?;
        stream.set_write_timeout(limit)?;
        let reader = stream.try_clone()?;
        Ok(Self {
            reader: BufReader::new(reader),
            writer: stream,
        })
    }

    fn ask(&mut self, request: &Value) -> std::io::Result<Value> {
        self.writer.write_all(format!("{request}\n").as_bytes())?;
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err(std::io::Error::new(
                ErrorKind::UnexpectedEof,
                "the server closed the connection",
            ));
        }
        serde_json::from_str(&line).map_err(std::io::Error::other)
    }
}

fn ask(client: &mut Client, request: &Value) -> Value {
    client
        .ask(request)
        .unwrap_or_else(|e| panic!("request {request} failed: {e}"))
}

fn search_loop(addr: String, stop: Arc<AtomicBool>) -> Result<u64, String> {
    let mut client = Client::open(&addr).map_err(|e| format!("connect: {e}"))?;
    let request = json!({"op":"search_notes","keyword":SEARCH_KEYWORD});
    let mut done = 0;
    while !stop.load(Ordering::SeqCst) {
        let reply = client.ask(&request).map_err(|e| format!("search: {e}"))?;
        if !reply["notes"].is_array() {
            return Err(format!("search failed: {reply}"));
        }
        done += 1;
    }
    Ok(done)
}

struct Searchers {
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<Result<u64, String>>>,
}

impl Searchers {
    fn start(addr: &str) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let handles = (0..SEARCHERS)
            .map(|_| {
                let stop = Arc::clone(&stop);
                let addr = addr.to_owned();
                thread::spawn(move || search_loop(addr, stop))
            })
            .collect();
        Self { stop, handles }
    }

    fn stop(&mut self) -> Result<Vec<u64>, String> {
        self.stop.store(true, Ordering::SeqCst);
        let mut done = Vec::new();
        let mut error = None;
        for handle in self.handles.drain(..) {
            match handle.join() {
                Ok(Ok(count)) => done.push(count),
                Ok(Err(e)) => {
                    error.get_or_insert(e);
                }
                Err(_) => {
                    error.get_or_insert_with(|| "a searching thread panicked".into());
                }
            }
        }
        match error {
            Some(e) => Err(e),
            None => Ok(done),
        }
    }
}

impl Drop for Searchers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

fn fill(url: &str) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let db = connect(url).await.unwrap();
        db.migrate().await.unwrap();
        let body = "a".repeat(FILL_BODY_BYTES);
        for i in 0..FILL_NOTES {
            let note = Note::new(format!("fill-{i}"), i as i64, "ann", "fill", body.clone());
            db.insert_note(&note, 0).await.unwrap();
        }
    });
}

fn log_path(db: &Path, mvcc: bool) -> PathBuf {
    if mvcc {
        db.with_extension("db-log")
    } else {
        let mut path = db.as_os_str().to_owned();
        path.push("-wal");
        PathBuf::from(path)
    }
}

fn log_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn wait_for_empty_log(path: &Path) -> bool {
    let deadline = Instant::now() + LIMIT;
    loop {
        if log_size(path) == 0 {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn run(mode: &str, mvcc: bool) {
    let folder = Folder::new(mode);
    let db = folder.database();
    let url = format!(
        "turso://{}{}",
        db.display(),
        if mvcc { "?mvcc" } else { "" }
    );
    fill(&url);

    let mut server = Server::start(&url);
    let mut searchers = Searchers::start(&server.addr);
    assert!(
        server.log.wait_for_failures(2),
        "expected two failed checkpoints; stderr: {:?}",
        server.log.lines()
    );

    let log_file = log_path(&db, mvcc);
    let mut writer = Client::open(&server.addr).unwrap();
    let mut acknowledged = Vec::new();
    let mut grown = false;
    for attempt in 0..WRITE_TRIES {
        let before = log_size(&log_file);
        for i in 0..WRITES_PER_TRY {
            let id = format!("while-{attempt}-{i}");
            let body = format!("{id} {}", "b".repeat(512));
            let request = json!({
                "op":"insert_note","id":id,"ts":(attempt * 10 + i) as i64,
                "author":"ann","kind":"written","body":body
            });
            let reply = ask(&mut writer, &request);
            assert_eq!(
                reply,
                json!({"ok": true}),
                "a note was not acknowledged: {reply}"
            );
            acknowledged.push(id);
        }
        if log_size(&log_file) > before {
            grown = true;
            break;
        }
    }
    assert!(
        grown,
        "the log did not grow while checkpoints failed; stderr: {:?}",
        server.log.lines()
    );

    let searches = searchers
        .stop()
        .unwrap_or_else(|e| panic!("{e}; stderr: {:?}", server.log.lines()));
    assert!(
        searches.iter().all(|&count| count > 0),
        "not every connection searched: {searches:?}"
    );
    assert!(
        wait_for_empty_log(&log_file),
        "the log stayed at {} bytes; stderr: {:?}",
        log_size(&log_file),
        server.log.lines()
    );

    server.stop();
    let restarted = Server::start(&url);
    let mut client = Client::open(&restarted.addr).unwrap();
    let count = ask(&mut client, &json!({"op":"count_notes"}));
    assert_eq!(
        count["count"],
        (FILL_NOTES + acknowledged.len()) as i64,
        "not every acknowledged note survived: {count}"
    );
}

#[test]
fn a_failed_checkpoint_is_reported_retried_and_loses_nothing_in_plain_mode() {
    run("plain", false);
}

#[test]
fn a_failed_checkpoint_is_reported_retried_and_loses_nothing_in_mvcc_mode() {
    run("mvcc", true);
}
