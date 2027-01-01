//! The MCP server and the token file: what it sends, when it reads the file again, and what
//! it says when the file or the server is not right.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crewlog::{Store, connect};
use harbormaster::{Access, Server, Tokens, WriterQueue};
use harbormaster_mcp::{CALL_LIMIT, McpServer};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::Instant;

const PC: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const NEXT_PC: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const WRONG: &str = "4444444444444444444444444444444444444444444444444444444444444444";

static DIRS: AtomicU32 = AtomicU32::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let n = DIRS.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("hm_mcp_token_{}_{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// A file that only its user can read, as `new-token` makes it.
    fn token(&self, content: &str) -> PathBuf {
        let path = self.0.join("token");
        std::fs::write(&path, content).unwrap();
        set_mode(&path, 0o600);
        path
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

async fn server_with_list() -> SocketAddr {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    let entry = Tokens::entry("pc", PC).unwrap();
    let access = Access::default().with_tokens(Tokens::parse(&entry).unwrap());
    let queue = WriterQueue::new(Arc::new(db));
    let server = Server::bind_with("127.0.0.1:0", queue, access)
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    addr
}

type Seen = Arc<Mutex<Vec<Value>>>;

/// Serves one connection after the other, answering each request with the next reply of its
/// list, and closing after the last one.
async fn scripted(connections: Vec<Vec<&'static str>>) -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Seen::default();
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        for replies in connections {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            for reply in replies {
                let mut request = String::new();
                socket.read_line(&mut request).await.unwrap();
                log.lock()
                    .unwrap()
                    .push(serde_json::from_str(&request).unwrap());
                socket
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        }
    });
    (addr, seen)
}

const WELCOME: &str = r#"{"ok":true,"machine":"pc"}"#;
const TASKS: &str = r#"{"tasks":[]}"#;

fn sent(token: &str) -> Value {
    json!({"op": "authenticate", "token": token})
}

fn mcp(addr: SocketAddr, file: &Path) -> McpServer {
    McpServer::connect_lazy(addr).with_token_file(file)
}

/// The text of a tool reply, `Err` when the reply is marked as an error.
async fn call(m: &mut McpServer, name: &str, args: Value) -> Result<String, String> {
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":name,"arguments":args}});
    let reply = m.handle_line(&request.to_string()).await.expect("a reply");
    let reply: Value = serde_json::from_str(&reply).unwrap();
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    if reply["result"]["isError"] == true {
        Err(text)
    } else {
        Ok(text)
    }
}

async fn list_tasks(m: &mut McpServer) -> Result<String, String> {
    call(m, "task_list", json!({})).await
}

fn assert_clean(said: &str) {
    for token in [PC, NEXT_PC, WRONG] {
        assert!(!said.contains(&token[..8]), "{said}");
    }
}

#[tokio::test]
async fn a_server_with_tokens_serves_a_call_once_the_file_is_named() {
    let dir = Dir::new();
    for content in [PC.to_owned(), format!("{PC}\n"), format!("{PC}\r\n")] {
        let mut m = mcp(server_with_list().await, &dir.token(&content));
        list_tasks(&mut m).await.unwrap();
        list_tasks(&mut m).await.unwrap();
    }
}

#[tokio::test]
async fn a_connection_that_was_made_without_the_token_is_not_used() {
    let dir = Dir::new();
    let addr = server_with_list().await;
    let mut m = McpServer::connect(addr)
        .await
        .unwrap()
        .with_token_file(dir.token(PC));
    list_tasks(&mut m).await.unwrap();
}

#[tokio::test]
async fn the_file_is_read_again_for_each_new_connection() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let (addr, seen) = scripted(vec![vec![WELCOME, TASKS], vec![WELCOME, TASKS]]).await;
    let mut m = mcp(addr, &file);
    list_tasks(&mut m).await.unwrap();
    dir.token(NEXT_PC);
    // The peer has closed, so this call finds the connection lost.
    list_tasks(&mut m).await.unwrap_err();
    list_tasks(&mut m).await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0], sent(PC));
    assert_eq!(seen[2], sent(NEXT_PC));
}

/// Makes a call with `file`, which must fail before anything is sent, and returns what it
/// said.
async fn refused_file(file: &Path) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut m = mcp(listener.local_addr().unwrap(), file);
    let said = list_tasks(&mut m).await.unwrap_err();
    assert!(
        listener.accept().is_err(),
        "a connection was opened: {said}"
    );
    assert!(said.contains("HARBORMASTER_TOKEN_FILE"), "{said}");
    assert_clean(&said);
    said
}

#[tokio::test]
async fn a_missing_file_is_named_as_such() {
    let dir = Dir::new();
    let said = refused_file(&dir.0.join("none")).await;
    assert!(said.contains("cannot read"), "{said}");
}

#[tokio::test]
async fn a_directory_is_not_a_token_file() {
    let dir = Dir::new();
    let said = refused_file(&dir.0).await;
    assert!(said.contains("not a file"), "{said}");
}

/// Opening a pipe would wait for a writer for ever, outside the limit of a call.
#[cfg(unix)]
#[test]
fn a_named_pipe_is_refused_at_once() {
    let dir = Dir::new();
    let pipe = dir.0.join("pipe");
    let made = std::process::Command::new("mkfifo")
        .args(["-m", "600"])
        .arg(&pipe)
        .status()
        .unwrap();
    assert!(made.success());
    // On a thread of its own: an open that waits would also stop the timers of a runtime.
    let (done, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        done.send(runtime.block_on(refused_file(&pipe))).unwrap();
    });
    let said = said.recv_timeout(Duration::from_secs(10)).expect("at once");
    assert!(said.contains("not a file"), "{said}");
}

/// The mark would be sent as a part of the token, and the server's answer would not name
/// the file.
#[tokio::test]
async fn a_file_that_starts_with_a_byte_order_mark_is_named_as_such() {
    let dir = Dir::new();
    for content in [format!("\u{feff}{PC}\n"), "\u{feff}".to_owned()] {
        let said = refused_file(&dir.token(&content)).await;
        assert!(said.contains("byte order mark"), "{said}");
    }
}

#[tokio::test]
async fn a_token_given_where_the_path_belongs_is_not_repeated() {
    refused_file(Path::new(PC)).await;
}

#[tokio::test]
async fn an_empty_file_is_named_as_such() {
    let dir = Dir::new();
    for content in ["", "\n", " \r\n"] {
        let said = refused_file(&dir.token(content)).await;
        assert!(said.contains("is empty"), "{said}");
    }
}

#[tokio::test]
async fn a_file_over_4096_bytes_is_refused() {
    let dir = Dir::new();
    let said = refused_file(&dir.token(&"1".repeat(4097))).await;
    assert!(said.contains("too long"), "{said}");

    let (addr, seen) = scripted(vec![vec![WELCOME, TASKS]]).await;
    let mut m = mcp(addr, &dir.token(&"1".repeat(4096)));
    list_tasks(&mut m).await.unwrap();
    assert_eq!(seen.lock().unwrap()[0], sent(&"1".repeat(4096)));
}

#[cfg(unix)]
#[tokio::test]
async fn a_file_that_others_have_rights_to_is_refused() {
    let dir = Dir::new();
    let file = dir.token(PC);
    for mode in [0o640, 0o604, 0o620, 0o602, 0o610, 0o601, 0o644] {
        set_mode(&file, mode);
        let said = refused_file(&file).await;
        assert!(said.contains("chmod 600"), "{mode:o}: {said}");
    }
    for mode in [0o400, 0o600, 0o700] {
        set_mode(&file, mode);
        let mut m = mcp(server_with_list().await, &file);
        list_tasks(&mut m).await.expect("only its user");
    }
}

#[tokio::test]
async fn a_wrong_token_gets_a_message_that_says_what_to_check() {
    let dir = Dir::new();
    let mut m = mcp(server_with_list().await, &dir.token(WRONG));
    for _ in 0..2 {
        let said = list_tasks(&mut m).await.unwrap_err();
        assert!(said.contains("did not accept the token"), "{said}");
        assert_clean(&said);
    }
}

#[tokio::test]
async fn a_server_that_is_too_old_for_tokens_gets_a_clear_message_and_no_request() {
    const TOO_OLD: &str =
        r#"{"error":"bad request: unknown variant `authenticate`, expected one of `insert_note`"}"#;
    let dir = Dir::new();
    let (addr, seen) = scripted(vec![vec![TOO_OLD, TASKS]]).await;
    let mut m = mcp(addr, &dir.token(PC));
    let said = list_tasks(&mut m).await.unwrap_err();
    assert!(said.contains("too old for tokens"), "{said}");
    assert!(said.contains("HARBORMASTER_TOKEN_FILE"), "{said}");
    assert_clean(&said);
    assert_eq!(*seen.lock().unwrap(), [sent(PC)]);
}

/// Another program may have the server's port, and may send back what it was sent.
#[tokio::test]
async fn an_answer_to_the_token_that_repeats_it_is_not_shown_with_it() {
    let dir = Dir::new();
    for answer in [
        r#"{"error":"bad 1111111111111111111111111111111111111111111111111111111111111111"}"#,
        r#"{"error":"bad 1111111111111111111111111111111111111111111111111111111111111111","code":"x"}"#,
    ] {
        let (addr, _) = scripted(vec![vec![answer]]).await;
        let mut m = mcp(addr, &dir.token(PC));
        let said = list_tasks(&mut m).await.unwrap_err();
        assert!(said.contains("bad [the token]"), "{said}");
        assert_clean(&said);
    }
}

#[tokio::test]
async fn a_later_answer_that_repeats_the_token_is_not_shown_with_it() {
    const REPEATED: &str =
        r#"{"error":"bad 1111111111111111111111111111111111111111111111111111111111111111"}"#;
    let dir = Dir::new();
    let (addr, _) = scripted(vec![vec![WELCOME, REPEATED, TASKS, REPEATED]]).await;
    let mut m = mcp(addr, &dir.token(PC));
    // On the connection that was just made, and on the one that is kept.
    for _ in 0..2 {
        let said = list_tasks(&mut m).await.unwrap_err();
        assert!(said.contains("bad [the token]"), "{said}");
        assert_clean(&said);
        let _ = list_tasks(&mut m).await;
    }
}

#[tokio::test]
async fn the_limit_of_a_call_covers_the_token() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut request = String::new();
        socket.read_line(&mut request).await.unwrap();
        tokio::time::pause();
        // Most of the limit goes on the token; the request itself is never answered.
        tokio::time::sleep(CALL_LIMIT - Duration::from_secs(10)).await;
        socket
            .write_all(format!("{WELCOME}\n").as_bytes())
            .await
            .unwrap();
        let _ = socket.read_to_end(&mut Vec::new()).await;
    });
    let dir = Dir::new();
    let mut m = mcp(addr, &dir.token(PC));
    let start = Instant::now();
    list_tasks(&mut m).await.unwrap_err();
    let took = start.elapsed();
    assert!(
        (CALL_LIMIT..CALL_LIMIT + Duration::from_secs(1)).contains(&took),
        "{took:?}"
    );
}

#[tokio::test]
async fn a_token_that_gets_no_answer_says_that_nothing_was_changed() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut request = String::new();
        socket.read_line(&mut request).await.unwrap();
        tokio::time::pause();
        let _ = socket.read_to_end(&mut Vec::new()).await;
    });
    let dir = Dir::new();
    let mut m = mcp(addr, &dir.token(PC));
    let said = call(
        &mut m,
        "note_add",
        json!({"author": "pc/a", "kind": "k", "body": "b"}),
    )
    .await
    .unwrap_err();
    assert!(said.contains("Nothing was changed"), "{said}");
    assert_clean(&said);
}

#[tokio::test]
async fn without_a_token_file_a_server_with_tokens_says_to_set_one() {
    let mut m = McpServer::connect_lazy(server_with_list().await);
    // The second call is on a new connection, so it says the same again.
    for _ in 0..2 {
        let said = call(
            &mut m,
            "note_add",
            json!({"author": "pc/a", "kind": "k", "body": "b"}),
        )
        .await
        .unwrap_err();
        assert!(said.contains("set HARBORMASTER_TOKEN_FILE"), "{said}");
        assert!(!said.contains("may have gone through"), "{said}");
    }
}

#[tokio::test]
async fn the_binary_reads_the_file_named_by_the_variable() {
    let dir = Dir::new();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_harbormaster-mcp"))
        .arg(server_with_list().await.to_string())
        .env("HARBORMASTER_TOKEN_FILE", dir.token(PC))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"task_list","arguments":{}}});
    stdin
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(20), out.read_line(&mut line))
        .await
        .expect("a reply")
        .unwrap();
    let reply: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
}
