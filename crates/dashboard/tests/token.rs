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
            sleep(STALE);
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
const REFUSAL: &str = r#"{"error":"no","code":"unauthorized"}"#;
/// Longer than a copy of the board is kept, so that it is read again.
const STALE: Duration = Duration::from_millis(5200);

#[test]
fn every_new_connection_starts_with_the_token_as_the_file_has_it_then() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let each = vec![WELCOME.to_owned(), TASKS.to_owned()];
    let (addr, seen) = scripted(vec![each.clone(), each]);
    let page = Page::start(&addr, Some(&file));
    assert!(page.board().starts_with("HTTP/1.1 200 OK\r\n"));
    dir.token(NEXT_PC);
    sleep(STALE);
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
    let (addr, seen) = scripted(vec![vec![REFUSAL.to_owned()]]);
    let page = Page::start(&addr, Some(&file));
    for _ in 0..5 {
        page.board();
    }
    assert_eq!(*seen.lock().unwrap(), [sent(WRONG)]);
}

#[test]
fn a_task_that_holds_the_token_is_shown_without_it() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let tasks = format!(
        r#"{{"tasks":[{{"id":"{PC}","title":"say {PC}","state":"claimed","owner":"{PC}","version":1}}]}}"#
    );
    let (addr, _) = scripted(vec![vec![WELCOME.to_owned(), tasks]]);
    let page = Page::start(&addr, Some(&file));
    let board = page.board();
    assert!(board.starts_with("HTTP/1.1 200 OK\r\n"), "{board}");
    assert!(board.contains("say [the token]"), "{board}");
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

#[test]
fn a_later_answer_that_repeats_the_token_is_logged_without_it() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let echo = format!(r#"{{"error":"heard {PC}"}}"#);
    let (addr, _) = scripted(vec![vec![WELCOME.to_owned(), echo]]);
    let page = Page::start(&addr, Some(&file));
    page.board();
    let log = page.log();
    assert!(log.contains("heard [the token]"), "{log}");
}

#[test]
fn a_token_the_file_had_before_is_not_logged_either() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let echo = format!(r#"{{"error":"heard {PC} and {NEXT_PC}"}}"#);
    let (addr, _) = scripted(vec![
        vec![WELCOME.to_owned(), TASKS.to_owned()],
        vec![WELCOME.to_owned(), echo],
    ]);
    let page = Page::start(&addr, Some(&file));
    page.board();
    dir.token(NEXT_PC);
    sleep(STALE);
    page.board();
    let log = page.log();
    assert!(log.contains("heard [the token] and [the token]"), "{log}");
}

#[test]
fn text_of_the_server_is_logged_escaped_and_short() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let long = "y".repeat(100_000);
    let forged = r"x\nharbormaster-dashboard: forged\n\u001b[2J";
    let at_once = format!(r#"{{"error":"{forged}{long}"}}"#);
    let later = format!(r#"{{"error":"{forged}{PC}{long}"}}"#);
    for replies in [vec![at_once], vec![WELCOME.to_owned(), later]] {
        let (addr, _) = scripted(vec![replies]);
        let page = Page::start(&addr, Some(&file));
        page.board();
        let log = page.log();
        assert!(log.len() < 1000, "{} bytes", log.len());
        assert_eq!(log.lines().count(), 1, "{log}");
        assert!(!log.contains('\u{1b}'), "{log:?}");
    }
}

#[test]
fn a_token_refused_again_after_a_good_read_is_said_again() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let (addr, _) = scripted(vec![
        vec![REFUSAL.to_owned()],
        vec![WELCOME.to_owned(), TASKS.to_owned()],
        vec![REFUSAL.to_owned()],
    ]);
    let page = Page::start(&addr, Some(&file));
    for status in ["503 ", "200 ", "503 "] {
        let board = page.board();
        assert!(board.starts_with(&format!("HTTP/1.1 {status}")), "{board}");
        sleep(STALE);
    }
    let log = page.log();
    assert_eq!(log.matches("did not accept the token").count(), 2, "{log}");
}

/// The page and the log after one look at the board of the peer at `addr`.
fn one_look(addr: &str) -> (String, String) {
    let dir = Dir::new();
    let file = dir.token(PC);
    let page = Page::start(addr, Some(&file));
    (page.board(), page.log())
}

#[test]
fn a_server_too_old_for_tokens_is_named_so() {
    let old = r#"{"error":"bad request: unknown variant `authenticate`, expected one of `x`"}"#;
    let (addr, _) = scripted(vec![vec![old.to_owned()]]);
    let (board, log) = one_look(&addr);
    assert!(board.contains(TOKEN_TROUBLE), "{board}");
    assert!(log.contains("is too old for tokens"), "{log}");
}

#[test]
fn a_connection_lost_over_the_token_is_not_blamed_on_the_token() {
    let (addr, _) = scripted(vec![]);
    let (board, log) = one_look(&addr);
    assert!(board.contains("the connection was lost"), "{board}");
    assert!(log.contains("cannot show harbormaster"), "{log}");
}

#[test]
fn an_answer_to_the_token_that_is_too_large_is_not_blamed_on_the_token() {
    let (addr, _) = scripted(vec![vec!["a".repeat(17 * 1024 * 1024)]]);
    let (board, log) = one_look(&addr);
    assert!(board.contains("too large"), "{board}");
    assert!(log.contains("over the limit"), "{log}");
}

#[test]
fn a_server_slow_to_answer_the_token_is_not_blamed_on_the_token() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    spawn(move || {
        let _held: Vec<_> = listener.incoming().collect();
    });
    let (board, log) = one_look(&addr);
    assert!(board.contains("the server took too long"), "{board}");
    assert!(log.contains("did not answer the token within 5s"), "{log}");
}

#[test]
fn a_bad_token_file_opens_no_connection() {
    let dir = Dir::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    listener.set_nonblocking(true).unwrap();
    let page = Page::start(&addr, Some(&dir.0.join("none")));
    assert!(page.board().contains(TOKEN_TROUBLE));
    let connection = listener.accept().map(|_| ()).map_err(|e| e.kind());
    assert_eq!(connection, Err(std::io::ErrorKind::WouldBlock));
}
