//! The commands that connect to a server, against one with a list of tokens: the token they
//! send comes from the file that `HARBORMASTER_TOKEN_FILE` names, and no output has it.

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use crewlog::{Snapshot, Store, connect};
use harbormaster::{Access, Server, Tokens, WriterQueue, backup};
use serde_json::json;
use tokio::runtime::Runtime;

const PROGRAM: &str = env!("CARGO_BIN_EXE_harbormaster");
const PC: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const WRONG: &str = "4444444444444444444444444444444444444444444444444444444444444444";

static DIRS: AtomicU32 = AtomicU32::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let n = DIRS.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("hm_cmd_token_{}_{n}", std::process::id()));
        std::fs::create_dir_all(dir.join("out")).unwrap();
        Self(dir)
    }

    /// A file that only its user can read, as `new-token` makes it.
    fn token(&self, content: &str) -> PathBuf {
        let path = self.0.join("token");
        std::fs::write(&path, content).unwrap();
        set_mode(&path, 0o600);
        path
    }

    fn backup(&self) -> String {
        self.0.join("out/board").to_str().unwrap().to_owned()
    }

    /// What is where the backups go, unfinished ones included.
    fn made(&self) -> Vec<String> {
        std::fs::read_dir(self.0.join("out"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: u32) {}

/// A server in this process, which goes on while the value lives.
struct Running {
    addr: String,
    _runtime: Runtime,
}

fn serve(access: Access) -> Running {
    let runtime = Runtime::new().unwrap();
    let addr = runtime.block_on(async {
        let db = connect("turso://:memory:").await.unwrap();
        db.migrate().await.unwrap();
        let queue = WriterQueue::new(Arc::new(db));
        let server = Server::bind_with("127.0.0.1:0", queue, access)
            .await
            .unwrap();
        let addr = server.local_addr().to_string();
        tokio::spawn(server.serve());
        addr
    });
    Running {
        addr,
        _runtime: runtime,
    }
}

fn with_tokens() -> Running {
    let entry = Tokens::entry("pc", PC).unwrap();
    serve(Access::default().with_tokens(Tokens::parse(&entry).unwrap()))
}

fn run(args: &[&str], token_file: Option<&Path>) -> Output {
    let mut command = Command::new(PROGRAM);
    command.args(args).env_remove("HARBORMASTER_TOKEN_FILE");
    if let Some(file) = token_file {
        command.env("HARBORMASTER_TOKEN_FILE", file);
    }
    let out = command.output().unwrap();
    for text in [&out.stdout, &out.stderr] {
        let text = String::from_utf8_lossy(text);
        for token in [PC, WRONG] {
            assert!(!text.contains(&token[..8]), "{text}");
        }
    }
    out
}

fn succeeds(args: &[&str], token_file: Option<&Path>) -> String {
    let out = run(args, token_file);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {said}");
    String::from_utf8(out.stdout).unwrap()
}

fn fails(args: &[&str], token_file: Option<&Path>) -> String {
    let out = run(args, token_file);
    assert_eq!(out.status.code(), Some(1), "{args:?}");
    assert!(out.stdout.is_empty(), "{args:?}");
    String::from_utf8(out.stderr).unwrap()
}

/// Every command that connects, writing its backup to `backup`.
fn commands<'a>(addr: &'a str, backup: &'a str) -> [Vec<&'a str>; 3] {
    [
        vec!["backup", addr, backup],
        vec!["set-repo-limit", addr, "web", "2"],
        vec!["list-repos", addr],
    ]
}

/// Runs each command with `token_file`. Each must fail, say `expected` and leave the board
/// and the backup directory as they were.
fn every_command_fails(token_file: Option<&Path>, expected: &str) {
    let dir = Dir::new();
    let server = with_tokens();
    for args in commands(&server.addr, &dir.backup()) {
        let said = fails(&args, token_file);
        assert!(said.contains(expected), "{args:?}: {said}");
        assert_eq!(dir.made(), [""; 0], "{args:?}");
    }
    let file = dir.token(PC);
    assert_eq!(succeeds(&["list-repos", &server.addr], Some(&file)), "");
}

#[test]
fn every_command_works_with_the_right_token() {
    let dir = Dir::new();
    let file = dir.token(&format!("{PC}\n"));
    let server = with_tokens();
    for args in commands(&server.addr, &dir.backup()) {
        succeeds(&args, Some(&file));
    }
    assert_eq!(dir.made(), ["board"]);
    let listed = succeeds(&["list-repos", &server.addr], Some(&file));
    assert_eq!(listed, "web limit 2 claimed 0\n");
}

#[test]
fn without_the_variable_a_server_with_tokens_refuses_every_command() {
    every_command_fails(None, "set HARBORMASTER_TOKEN_FILE");
}

#[test]
fn a_token_file_that_is_not_there_fails_every_command() {
    let dir = Dir::new();
    every_command_fails(
        Some(&dir.0.join("none")),
        "cannot read the token file named by HARBORMASTER_TOKEN_FILE",
    );
}

#[test]
fn a_token_given_where_the_path_belongs_is_not_repeated() {
    every_command_fails(Some(Path::new(PC)), "cannot read the token file");
}

#[test]
fn an_empty_token_file_fails_every_command() {
    let dir = Dir::new();
    every_command_fails(Some(&dir.token("\n")), "is empty");
}

#[test]
fn a_wrong_token_fails_every_command() {
    let dir = Dir::new();
    every_command_fails(Some(&dir.token(WRONG)), "did not accept the token");
}

#[cfg(unix)]
#[test]
fn a_token_file_that_others_can_read_fails_every_command() {
    let dir = Dir::new();
    let file = dir.token(PC);
    set_mode(&file, 0o644);
    every_command_fails(Some(&file), "chmod 600");
}

#[test]
fn without_a_list_the_commands_work_with_and_without_a_token_file() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let server = serve(Access::default());
    for token_file in [None, Some(file.as_path())] {
        for args in commands(&server.addr, &dir.backup()) {
            succeeds(&args, token_file);
        }
        std::fs::remove_file(dir.backup()).unwrap();
    }
}

/// A peer that answers the first line with `reply`, closes, and gives the lines it read.
fn peer(reply: &'static str) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let read = std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        let mut socket = BufReader::new(socket);
        let mut first = String::new();
        socket.read_line(&mut first).unwrap();
        writeln!(socket.get_mut(), "{reply}").unwrap();
        socket
            .get_ref()
            .shutdown(std::net::Shutdown::Write)
            .unwrap();
        // Whatever came after the first line.
        let mut rest = String::new();
        let _ = socket.read_line(&mut rest);
        rest
    });
    (addr, read)
}

#[test]
fn a_server_that_is_too_old_for_tokens_gets_no_request() {
    let dir = Dir::new();
    let file = dir.token(PC);
    for at in 0..3 {
        let (addr, rest) = peer(
            r#"{"error":"bad request: unknown variant `authenticate`, expected one of `insert_note`"}"#,
        );
        let said = fails(&commands(&addr, &dir.backup())[at], Some(&file));
        assert!(said.contains("too old for tokens"), "{said}");
        assert!(said.contains("Nothing was changed"), "{said}");
        assert_eq!(rest.join().unwrap(), "");
        assert_eq!(dir.made(), [""; 0]);
    }
}

/// Another program may have the server's port, and may send back what it was sent.
#[test]
fn an_answer_that_repeats_the_token_is_not_shown_with_it() {
    let dir = Dir::new();
    let file = dir.token(PC);
    for answer in [
        r#"{"error":"bad 1111111111111111111111111111111111111111111111111111111111111111"}"#,
        r#"{"error":"bad 1111111111111111111111111111111111111111111111111111111111111111","code":"x"}"#,
    ] {
        for at in 0..3 {
            let (addr, rest) = peer(answer);
            let said = fails(&commands(&addr, &dir.backup())[at], Some(&file));
            assert!(said.contains("bad [the token]"), "{said}");
            rest.join().unwrap();
        }
    }
}

/// A peer that takes the token and answers the first request with it.
#[test]
fn a_later_answer_that_repeats_the_token_is_not_shown_with_it() {
    let dir = Dir::new();
    let file = dir.token(PC);
    for at in 0..3 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let mut socket = BufReader::new(socket);
            for reply in [
                r#"{"ok":true,"machine":"pc"}"#.to_owned(),
                format!(r#"{{"error":"bad {PC}"}}"#),
            ] {
                socket.read_line(&mut String::new()).unwrap();
                writeln!(socket.get_mut(), "{reply}").unwrap();
            }
        });
        let said = fails(&commands(&addr, &dir.backup())[at], Some(&file));
        assert!(said.contains("bad [the token]"), "{said}");
        assert_eq!(dir.made(), [""; 0]);
    }
}

#[test]
fn a_peer_that_closes_without_an_answer_is_said_to_have_done_so() {
    let dir = Dir::new();
    let file = dir.token(PC);
    for at in 0..3 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            BufReader::new(socket)
                .read_line(&mut String::new())
                .unwrap();
        });
        let said = fails(&commands(&addr, &dir.backup())[at], Some(&file));
        assert!(said.contains("closed the connection"), "{said}");
        assert!(said.contains("Nothing was changed"), "{said}");
    }
}

#[test]
fn an_answer_to_the_token_without_ok_gets_no_request() {
    let dir = Dir::new();
    let file = dir.token(PC);
    for answer in [r#"{"ok":false}"#, r#"{"ok":"true"}"#, "{}"] {
        for at in 0..3 {
            let (addr, rest) = peer(answer);
            let said = fails(&commands(&addr, &dir.backup())[at], Some(&file));
            assert!(said.contains("did not say ok"), "{said}");
            assert_eq!(rest.join().unwrap(), "");
            assert_eq!(dir.made(), [""; 0]);
        }
    }
}

/// An answer is read up to 8 KiB, so that a peer cannot make a command hold any amount.
#[test]
fn an_answer_to_the_token_that_is_too_long_is_not_taken() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let answer: &str = format!(r#"{{"ok":true,"more":"{}"}}"#, "x".repeat(8 * 1024)).leak();
    for at in 0..3 {
        let (addr, rest) = peer(answer);
        let said = fails(&commands(&addr, &dir.backup())[at], Some(&file));
        assert!(said.contains("not one of harbormaster"), "{said}");
        let _ = rest.join();
        assert_eq!(dir.made(), [""; 0]);
    }
}

#[test]
fn a_bad_token_file_opens_no_connection() {
    let dir = Dir::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    for args in commands(&addr, &dir.backup()) {
        let said = fails(&args, Some(&dir.0.join("none")));
        assert!(said.contains("cannot read the token file"), "{said}");
        let seen = listener.accept().map(|_| ()).map_err(|e| e.kind());
        assert_eq!(seen, Err(ErrorKind::WouldBlock), "{args:?}");
    }
}

/// A token that is written differently between quotes, as the file may hold any text.
const ODD: &str = r#"pass word "q" long\x"#;

/// A peer that takes any token and answers each later request with the next of `replies`.
fn peer_that_accepts(replies: Vec<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        let mut socket = BufReader::new(socket);
        for reply in std::iter::once(r#"{"ok":true}"#.to_owned()).chain(replies) {
            socket.read_line(&mut String::new()).unwrap();
            writeln!(socket.get_mut(), "{reply}").unwrap();
        }
    });
    addr
}

#[test]
fn a_warning_that_names_a_repo_does_not_show_the_token() {
    let dir = Dir::new();
    for token in [PC, ODD] {
        let file = dir.token(token);
        for name in [token.to_owned(), format!("a {token} b")] {
            let repos = json!({"repos": [{"repo": name, "limit": 1, "claimed": 0}]});
            let addr = peer_that_accepts(vec![repos.to_string(), r#"{"ok":true}"#.into()]);
            let out = run(&["set-repo-limit", &addr, "web", "2"], Some(&file));
            let said = String::from_utf8(out.stderr).unwrap();
            assert!(out.status.success(), "{said}");
            assert!(said.contains("[the token]"), "{said}");
            assert!(!said.contains("pass"), "{said}");
        }
    }
}

/// An error of the backup reader quotes what it was sent: here the version in the first line.
#[test]
fn an_error_that_quotes_the_token_does_not_show_it() {
    let dir = Dir::new();
    let file = dir.token(ODD);
    let header = backup::lines(&Snapshot::default(), 0)
        .next()
        .unwrap()
        .unwrap();
    let quoted = |text: &str| json!(text).to_string();
    let header = header.replace(&quoted(env!("CARGO_PKG_VERSION")), &quoted(ODD));
    let addr = peer_that_accepts(vec![format!("{header}x")]);
    let said = fails(&["backup", &addr, &dir.backup()], Some(&file));
    assert!(said.contains("[the token]"), "{said}");
    assert!(!said.contains("pass"), "{said}");
    assert_eq!(dir.made(), [""; 0]);
}

/// Neither program can take the reading of the file from the other without a new public
/// name, so each has a copy.
#[test]
fn both_programs_read_the_token_file_with_the_same_code() {
    let ours = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mcp = ours.join("../mcp");
    // A published package has no other crate beside it.
    if !mcp.is_dir() {
        return;
    }
    let read = |dir: &Path| std::fs::read_to_string(dir.join("src/token_file.rs")).unwrap();
    assert_eq!(read(ours), read(&mcp));
}
