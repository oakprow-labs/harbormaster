//! The program against a server with a list of tokens: the token it sends comes from the
//! file that `HARBORMASTER_TOKEN_FILE` names, and neither its log nor its page has it.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{sleep, spawn};
use std::time::Duration;

use crewlog::{Store, connect};
use harbormaster::{Access, Server, Tokens, WriterQueue};
use harbormaster_client::{Client, NewTask};
use tokio::runtime::Runtime;

const PROGRAM: &str = env!("CARGO_BIN_EXE_harbormaster-dashboard");
const PC: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const NEXT_PC: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const WRONG: &str = "4444444444444444444444444444444444444444444444444444444444444444";

static DIRS: AtomicU32 = AtomicU32::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let n = DIRS.fetch_add(1, Ordering::SeqCst);
        let name = format!("hm_page_token_{}_{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// A file that only its user can read, as `new-token` makes it.
    fn token(&self, content: &str) -> PathBuf {
        let path = self.0.join("token");
        std::fs::write(&path, content).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(0o600);
            std::fs::set_permissions(&path, mode).unwrap();
        }
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A server in this process with one task, which goes on while the value lives.
struct Running {
    addr: String,
    _runtime: Runtime,
}

fn server(with_list: bool) -> Running {
    let runtime = Runtime::new().unwrap();
    let addr = runtime.block_on(async {
        let db = connect("turso://:memory:").await.unwrap();
        db.migrate().await.unwrap();
        let mut access = Access::default();
        if with_list {
            let entry = Tokens::entry("pc", PC).unwrap();
            access = access.with_tokens(Tokens::parse(&entry).unwrap());
        }
        let queue = WriterQueue::new(Arc::new(db));
        let server = Server::bind_with("127.0.0.1:0", queue, access)
            .await
            .unwrap();
        let addr = server.local_addr();
        tokio::spawn(server.serve());
        let mut client = Client::connect(addr).await.unwrap();
        if with_list {
            client.authenticate(PC).await.unwrap();
        }
        let task = NewTask::new("t1", "Paint the hull", "pc/eve");
        client.create_task(&task).await.unwrap();
        addr.to_string()
    });
    Running {
        addr,
        _runtime: runtime,
    }
}

struct Page {
    child: Child,
    addr: String,
    log: Arc<Mutex<String>>,
}

impl Page {
    fn start(server: &str, token_file: Option<&Path>) -> Self {
        let mut command = Command::new(PROGRAM);
        command
            .args([server, "127.0.0.1:0"])
            .env_remove("HARBORMASTER_TOKEN_FILE")
            .stderr(Stdio::piped());
        if let Some(file) = token_file {
            command.env("HARBORMASTER_TOKEN_FILE", file);
        }
        let mut child = command.spawn().unwrap();
        let mut errors = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        errors.read_line(&mut line).unwrap();
        let addr = line
            .trim_end()
            .strip_prefix("harbormaster-dashboard listening on http://")
            .and_then(|rest| rest.strip_suffix('/'))
            .unwrap_or_else(|| panic!("{line}"))
            .to_owned();
        let log = Arc::new(Mutex::new(String::new()));
        let kept = Arc::clone(&log);
        spawn(move || {
            let mut line = String::new();
            while errors.read_line(&mut line).is_ok_and(|read| read > 0) {
                kept.lock().unwrap().push_str(&line);
                line.clear();
            }
        });
        Self { child, addr, log }
    }

    fn board(&self) -> String {
        let mut stream = TcpStream::connect(&self.addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        write!(stream, "GET / HTTP/1.1\r\nHost: {}\r\n\r\n", self.addr).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        for token in [PC, NEXT_PC, WRONG] {
            assert!(!reply.contains(&token[..8]), "{reply}");
        }
        reply
    }

    /// All that the program has logged by now.
    fn log(&self) -> String {
        sleep(Duration::from_millis(200));
        let log = self.log.lock().unwrap().clone();
        for token in [PC, NEXT_PC, WRONG] {
            assert!(!log.contains(&token[..8]), "{log}");
        }
        log
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const TOKEN_TROUBLE: &str = "Cannot read the board: something is wrong with the token";

#[test]
fn the_page_shows_a_board_that_needs_a_token() {
    let dir = Dir::new();
    let file = dir.token(&format!("{PC}\n"));
    for with_list in [true, false] {
        let server = server(with_list);
        let page = Page::start(&server.addr, Some(&file));
        let board = page.board();
        assert!(board.starts_with("HTTP/1.1 200 OK\r\n"), "{board}");
        assert!(board.contains("Paint the hull"), "{board}");
        assert_eq!(page.log(), "");
    }
}

#[test]
fn a_missing_or_wrong_token_is_said_once() {
    let dir = Dir::new();
    let wrong = dir.token(WRONG);
    let none = dir.0.join("none");
    let server = server(true);
    for (token_file, expected) in [
        (None, "needs a token: set HARBORMASTER_TOKEN_FILE"),
        (Some(wrong.as_path()), "did not accept the token"),
        (Some(none.as_path()), "cannot read the token file"),
    ] {
        let page = Page::start(&server.addr, token_file);
        for _ in 0..2 {
            let board = page.board();
            assert!(board.starts_with("HTTP/1.1 503 "), "{board}");
            assert!(board.contains(TOKEN_TROUBLE), "{board}");
            assert!(!board.contains("Paint the hull"), "{board}");
            // Longer than a copy of the board is kept, so that it is read again.
            sleep(Duration::from_millis(5200));
        }
        let log = page.log();
        assert_eq!(log.lines().count(), 1, "{log}");
        assert!(log.starts_with("harbormaster-dashboard: "), "{log}");
        assert!(log.contains(expected), "{log}");
    }
}

type Seen = Arc<Mutex<Vec<String>>>;

/// Serves one connection after the other, answering each line with the next reply of its
/// list, closing after the last one, and keeping the lines it read.
fn scripted(connections: Vec<Vec<String>>) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let seen = Seen::default();
    let kept = Arc::clone(&seen);
    spawn(move || {
        let mut connections = connections.into_iter();
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            let replies = connections.next().unwrap_or_default();
            if replies.is_empty() {
                kept.lock().unwrap().push("another connection".into());
            }
            for reply in replies {
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                kept.lock().unwrap().push(line.trim_end().to_owned());
                writeln!(stream.get_mut(), "{reply}").unwrap();
            }
        }
    });
    (addr, seen)
}

fn sent(token: &str) -> String {
    format!(r#"{{"op":"authenticate","token":"{token}"}}"#)
}

const WELCOME: &str = r#"{"ok":true,"machine":"pc"}"#;
const TASKS: &str = r#"{"tasks":[]}"#;
const LIST: &str = r#"{"op":"list_tasks"}"#;

#[test]
fn every_new_connection_starts_with_the_token_as_the_file_has_it_then() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let each = vec![WELCOME.to_owned(), TASKS.to_owned()];
    let (addr, seen) = scripted(vec![each.clone(), each]);
    let page = Page::start(&addr, Some(&file));
    assert!(page.board().starts_with("HTTP/1.1 200 OK\r\n"));
    dir.token(NEXT_PC);
    sleep(Duration::from_millis(5200));
    assert!(page.board().starts_with("HTTP/1.1 200 OK\r\n"));
    assert_eq!(
        *seen.lock().unwrap(),
        [&sent(PC), LIST, &sent(NEXT_PC), LIST]
    );
}

#[test]
fn a_refused_token_is_not_tried_again_for_each_viewer() {
    let dir = Dir::new();
    let file = dir.token(WRONG);
    let refusal = r#"{"error":"no","code":"unauthorized"}"#;
    let (addr, seen) = scripted(vec![vec![refusal.to_owned()]]);
    let page = Page::start(&addr, Some(&file));
    for _ in 0..5 {
        page.board();
    }
    assert_eq!(*seen.lock().unwrap(), [sent(WRONG)]);
}

#[test]
fn an_answer_that_repeats_the_token_is_logged_without_it() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let echo = format!(r#"{{"error":"heard {PC}"}}"#);
    let (addr, _) = scripted(vec![vec![echo]]);
    let page = Page::start(&addr, Some(&file));
    page.board();
    let log = page.log();
    assert!(log.contains("heard [the token]"), "{log}");
}
