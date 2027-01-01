//! The program against a server with a list of tokens: the token it sends comes from the
//! file that `HARBORMASTER_TOKEN_FILE` names, and neither its output nor the agents it
//! starts get it.

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::spawn;

use crewlog::{Store, connect};
use harbormaster::{Access, Server, Tokens, WriterQueue};
use harbormaster_client::{Client, NewTask, Task};
use harbormaster_waker::rules::SWITCH_TASK;
use harbormaster_waker::state::State;
use harbormaster_waker::state_file::StateFile;
use serde_json::json;
use tokio::runtime::Runtime;

const PROGRAM: &str = env!("CARGO_BIN_EXE_harbormaster-waker");
const VARIABLE: &str = "HARBORMASTER_TOKEN_FILE";
const PC: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const WRONG: &str = "4444444444444444444444444444444444444444444444444444444444444444";

static DIRS: AtomicU32 = AtomicU32::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let n = DIRS.fetch_add(1, Ordering::SeqCst);
        let name = format!("hm_waker_token_{}_{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        Self(std::fs::canonicalize(dir).unwrap())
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

    #[cfg(unix)]
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    /// Leaves what a waker that has run leaves, which `start` asks for.
    fn used_by_a_waker(&self) {
        let file = StateFile::open(&self.0.join("state")).unwrap();
        file.save(&State::default()).unwrap();
    }

    /// The path of a config with the session `pc/alice`, whose program runs this script
    /// here.
    fn config(&self, script: &str) -> String {
        let dir = self.0.display();
        let text = format!(
            "poll-seconds = 2\n[pc/alice]\nprogram = /bin/sh\narg = -c\narg = {script}\n\
             dir = {dir}\n"
        );
        std::fs::write(self.0.join("config"), text).unwrap();
        self.path("config")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A server in this process, which goes on while the value lives.
struct Running {
    addr: String,
    runtime: Runtime,
}

impl Running {
    fn new(with_list: bool) -> Self {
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
            let addr = server.local_addr().to_string();
            tokio::spawn(server.serve());
            addr
        });
        Self { addr, runtime }
    }

    /// A client that a server with and without a list serves.
    async fn client(&self) -> Client {
        let mut client = Client::connect(self.addr.parse().unwrap()).await.unwrap();
        client.authenticate(PC).await.unwrap();
        client
    }

    fn switch(&self) -> Option<Task> {
        self.runtime.block_on(async {
            let mut client = self.client().await;
            client.get_task(SWITCH_TASK).await.unwrap()
        })
    }

    #[cfg(unix)]
    fn task_for_alice(&self) {
        self.runtime.block_on(async {
            let mut client = self.client().await;
            let mut task = NewTask::new("t1", "T", "pc/eve");
            task.assignee = Some("pc/alice".into());
            client.create_task(&task).await.unwrap();
        });
    }
}

fn waker(args: &[&str], token_file: Option<&Path>) -> Command {
    let mut command = Command::new(PROGRAM);
    command
        .args(args)
        .env_remove(VARIABLE)
        .env_remove("HARBORMASTER_WAKER_SESSION")
        .stdin(Stdio::null());
    if let Some(file) = token_file {
        command.env(VARIABLE, file);
    }
    command
}

fn hides_the_tokens(said: &str) {
    for token in [PC, WRONG] {
        assert!(!said.contains(&token[..8]), "{said}");
    }
}

/// Runs one command to its end: whether it went well, and all that it said.
fn command(args: &[&str], token_file: Option<&Path>) -> (bool, String) {
    let out = waker(args, token_file).output().unwrap();
    let said = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
    hides_the_tokens(&said);
    (out.status.success(), said)
}

fn well(args: &[&str], token_file: &Path) -> String {
    let (well, said) = command(args, Some(token_file));
    assert!(well, "{args:?}: {said}");
    said
}

#[test]
fn the_switch_commands_work_with_the_token() {
    let dir = Dir::new();
    let file = dir.token(PC);
    for with_list in [true, false] {
        let server = Running::new(with_list);
        well(&["switch-on", &server.addr], &file);
        let switch = server.switch().unwrap();
        assert_eq!(switch.state, "open");
        assert_eq!(switch.created_by.as_deref(), Some("harbormaster-waker"));
        well(&["stop", &server.addr], &file);
        assert_eq!(server.switch().unwrap().state, "cancelled");
        well(&["switch-on", &server.addr], &file);
        assert_eq!(server.switch().unwrap().state, "open");
    }
}

#[cfg(unix)]
#[test]
fn the_commands_that_read_the_board_work_with_the_token() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let server = Running::new(true);
    let (addr, config, folder) = (&server.addr, dir.config("true"), dir.path(""));
    well(&["switch-on", addr], &file);
    server.task_for_alice();
    dir.used_by_a_waker();
    let said = well(&["status", addr, &config, &folder], &file);
    assert!(said.contains("the switch on the board: on"), "{said}");
    let said = well(&["run", "--dry-run", addr, &config, &folder], &file);
    assert!(said.contains("pc/alice: would be started"), "{said}");
    well(&["start", addr, &folder], &file);
    well(&["stop", "--now", addr, &folder], &file);
    assert_eq!(server.switch().unwrap().state, "cancelled");
}

#[test]
fn a_missing_or_wrong_token_fails_every_command_and_changes_nothing() {
    let dir = Dir::new();
    let right = dir.token(PC);
    let server = Running::new(true);
    well(&["switch-on", &server.addr], &right);
    dir.used_by_a_waker();
    let other = Dir::new();
    let wrong = other.token(WRONG);
    let (addr, config, folder) = (&server.addr, dir.config("true"), dir.path(""));
    let mut commands = vec![
        vec!["stop", addr.as_str()],
        vec!["switch-on", addr.as_str()],
    ];
    if cfg!(unix) {
        commands.push(vec!["status", addr, &config, &folder]);
        commands.push(vec!["run", "--dry-run", addr, &config, &folder]);
        commands.push(vec!["start", addr, &folder]);
    }
    let none = other.0.join("none");
    for (token_file, expected) in [
        (
            None,
            "the server needs a token: set HARBORMASTER_TOKEN_FILE",
        ),
        (Some(wrong.as_path()), "did not accept the token"),
        (Some(none.as_path()), "cannot read the token file"),
        (Some(Path::new(PC)), "cannot read the token file"),
    ] {
        for args in &commands {
            let (well, said) = command(args, token_file);
            assert!(!well, "{args:?}: {said}");
            assert!(said.contains(expected), "{args:?}: {said}");
        }
    }
    assert_eq!(server.switch().unwrap().state, "open");
}

type Seen = Arc<Mutex<Vec<String>>>;

/// Answers the first line of each connection with `reply` and closes it, keeping the lines.
fn peer(reply: &str) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let seen = Seen::default();
    let (kept, reply) = (Arc::clone(&seen), reply.to_owned());
    spawn(move || {
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            kept.lock().unwrap().push(line.trim_end().to_owned());
            let _ = writeln!(stream.get_mut(), "{reply}");
        }
    });
    (addr, seen)
}

#[test]
fn an_answer_that_repeats_the_token_is_said_without_it() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let (addr, _) = peer(&format!(r#"{{"error":"heard {PC}"}}"#));
    let (well, said) = command(&["stop", &addr], Some(&file));
    assert!(!well, "{said}");
    assert!(said.contains("heard [the token]"), "{said}");
}

/// Reads one line for each reply and answers with it, on every connection.
fn scripted(replies: &[&str]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let replies: Vec<String> = replies.iter().map(|&reply| reply.to_owned()).collect();
    spawn(move || {
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            for reply in &replies {
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                // A command that has read enough may be gone.
                let _ = writeln!(stream.get_mut(), "{reply}");
            }
        }
    });
    addr
}

const WELCOME: &str = r#"{"ok":true,"machine":"pc"}"#;

/// The commands that connect, one for each way there is to connect.
fn connecting(addr: &str, dir: &Dir) -> Vec<Vec<String>> {
    let mut commands = vec![vec!["stop".into(), addr.to_owned()]];
    if cfg!(unix) {
        dir.used_by_a_waker();
        let (config, folder) = (dir.config("true"), dir.path(""));
        commands.push(vec!["status".into(), addr.to_owned(), config, folder]);
    }
    commands
}

/// What a command that fails says.
fn refused(args: &[String], token_file: &Path) -> String {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (well, said) = command(&args, Some(token_file));
    assert!(!well, "{args:?}: {said}");
    said
}

#[test]
fn text_of_the_server_is_said_escaped_and_short() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let long = "y".repeat(100_000);
    let error = format!(r#"{{"error":"x\nharbormaster-waker: forged\n\u001b[2J{long}"}}"#);
    for replies in [&[error.as_str()][..], &[WELCOME, &error]] {
        for args in connecting(&scripted(replies), &dir) {
            let said = refused(&args, &file);
            assert!(said.len() < 1000, "{args:?}: {} bytes", said.len());
            assert!(!said.contains('\u{1b}'), "{args:?}: {said:?}");
            let forged = |line: &str| line.starts_with("harbormaster-waker: forged");
            assert!(!said.lines().any(forged), "{args:?}: {said}");
        }
    }
}

#[test]
fn a_later_answer_that_repeats_the_token_is_said_without_it() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let echo = format!(r#"{{"error":"heard {PC}"}}"#);
    for args in connecting(&scripted(&[WELCOME, &echo]), &dir) {
        let said = refused(&args, &file);
        assert!(said.contains("heard [the token]"), "{args:?}: {said}");
    }
}

/// A task as the server sends it.
fn task(id: &str, state: &str, owner: Option<&str>) -> serde_json::Value {
    json!({"id": id, "title": "T", "state": state, "owner": owner, "version": 1,
        "assignee": "pc/alice"})
}

fn the_switch(state: &str, owner: Option<&str>) -> String {
    json!({"task": task(SWITCH_TASK, state, owner)}).to_string()
}

#[test]
fn a_token_as_the_owner_or_state_of_the_switch_is_said_without_it() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let claimed = the_switch("claimed", Some(PC));
    let stuck = the_switch(PC, None);
    let not_cancelled = r#"{"cancelled":false}"#;
    for (name, replies) in [
        ("stop", &[WELCOME, &claimed, not_cancelled][..]),
        ("switch-on", &[WELCOME, &claimed]),
        ("switch-on", &[WELCOME, &stuck]),
    ] {
        let said = refused(&[name.into(), scripted(replies)], &file);
        assert!(said.contains("[the token]"), "{name}: {said}");
    }
}

#[cfg(unix)]
#[test]
fn a_token_as_the_state_of_the_switch_is_not_said_by_status_or_start() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let stuck = the_switch(PC, None);
    let none = r#"{"tasks":[],"notes":[]}"#;
    let addr = scripted(&[WELCOME, &stuck, none, none]);
    dir.used_by_a_waker();
    let (config, folder) = (dir.config("true"), dir.path(""));
    let said = well(&["status", &addr, &config, &folder], &file);
    assert!(said.contains("its task is \"[the token]\""), "{said}");
    let said = refused(&["start".into(), addr, folder], &file);
    assert!(said.contains("its task is \"[the token]\""), "{said}");
}

/// A token made by hand may hold what is written with an escape between quotes.
#[test]
fn a_token_repeated_between_quotes_is_said_without_it() {
    const QUOTED: &str = r#"ab"cd\ef-0123456789"#;
    let dir = Dir::new();
    let file = dir.token(QUOTED);
    let echo = json!({"error": format!("heard {QUOTED:?}")}).to_string();
    let said = refused(&["stop".into(), scripted(&[WELCOME, &echo])], &file);
    assert!(said.contains("[the token]"), "{said}");
    assert!(!said.contains("ef-0123"), "{said}");
}

#[test]
fn a_server_too_old_for_tokens_is_named_so() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let old = r#"{"error":"bad request: unknown variant `authenticate`, expected one of `x`"}"#;
    for args in connecting(&scripted(&[old]), &dir) {
        let said = refused(&args, &file);
        assert!(said.contains("is too old for tokens"), "{args:?}: {said}");
    }
}

#[test]
fn an_answer_to_the_token_has_a_size_limit() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    spawn(move || {
        let chunk = vec![b'a'; 1024 * 1024];
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            // More than any answer may be, and no end of the line.
            for _ in 0..80 {
                if stream.get_mut().write_all(&chunk).is_err() {
                    break;
                }
            }
        }
    });
    for args in connecting(&addr, &dir) {
        let said = refused(&args, &file);
        assert!(said.contains("over the limit"), "{args:?}: {said}");
    }
}

#[test]
fn a_server_that_does_not_answer_the_token_is_not_waited_for_long() {
    let dir = Dir::new();
    let file = dir.token(PC);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    spawn(move || {
        let _held: Vec<_> = listener.incoming().collect();
    });
    let said = refused(&["stop".into(), addr], &file);
    assert!(
        said.contains("did not answer the token within 20s"),
        "{said}"
    );
}

#[test]
fn a_bad_token_file_opens_no_connection() {
    let dir = Dir::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    listener.set_nonblocking(true).unwrap();
    for args in connecting(&addr, &dir) {
        let said = refused(&args, &dir.0.join("none"));
        assert!(said.contains("cannot read the token file"), "{said}");
        let connection = listener.accept().map(|_| ()).map_err(|e| e.kind());
        assert_eq!(connection, Err(ErrorKind::WouldBlock), "{args:?}");
    }
}

/// What `run` does, which starts agents only where there are process groups.
#[cfg(unix)]
mod running {
    use std::process::Child;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use super::*;

    /// A `run` that goes on until the value is dropped. Its log is the file `said`.
    struct Run(Child);

    impl Drop for Run {
        fn drop(&mut self) {
            // Asked first, so that it ends its runs.
            let _ = Command::new("kill").arg(self.0.id().to_string()).status();
            let _ = self.0.wait();
        }
    }

    /// Starts `run` in the folder above `dir`, with the state and the log in `dir`.
    fn run(server: &str, config: &str, token_file: Option<&Path>, dir: &Dir) -> Run {
        let said = std::fs::File::create(dir.0.join("said")).unwrap();
        let mut command = waker(&["run", server, config, &dir.path("")], token_file);
        command.current_dir(dir.0.parent().unwrap()).stderr(said);
        Run(command.spawn().unwrap())
    }

    fn until(what: &str, is_so: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !is_so() {
            assert!(Instant::now() < deadline, "waited too long for {what}");
            sleep(Duration::from_millis(20));
        }
    }

    /// The agent's `harbormaster-mcp` needs the path of the file, from whatever folder the
    /// agent starts in, and never the token.
    #[test]
    fn an_agent_gets_the_whole_path_of_the_token_file_and_not_the_token() {
        let (dir, work) = (Dir::new(), Dir::new());
        let file = dir.token(PC);
        let server = Running::new(true);
        well(&["switch-on", &server.addr], &file);
        server.task_for_alice();
        // From the folder where the waker starts. The agent starts in `work`.
        let relative = Path::new(dir.0.file_name().unwrap()).join("token");
        let config = work.config("echo $0 $@ > args; env > env.part; mv env.part env");
        let waker = run(&server.addr, &config, Some(&relative), &dir);
        until("the agent", || !work.read("env").is_empty());
        drop(waker);
        let env = work.read("env");
        let prefix = format!("{VARIABLE}=");
        let given = env.lines().find_map(|line| line.strip_prefix(&prefix));
        let given = Path::new(given.unwrap_or_else(|| panic!("{env}")));
        assert!(given.is_absolute(), "{env}");
        // Not as text: the temporary folder of macOS is behind a link.
        assert_eq!(given.canonicalize().unwrap(), file.canonicalize().unwrap());
        hides_the_tokens(&env);
        hides_the_tokens(&work.read("args"));
        hides_the_tokens(&dir.read("said"));
    }

    #[test]
    fn without_the_variable_an_agent_has_none() {
        let dir = Dir::new();
        let server = Running::new(false);
        let (well, said) = command(&["switch-on", &server.addr], None);
        assert!(well, "{said}");
        server.task_for_alice();
        let config = dir.config("env > env.part; mv env.part env");
        let waker = run(&server.addr, &config, None, &dir);
        until("the agent", || !dir.read("env").is_empty());
        drop(waker);
        assert!(!dir.read("env").contains(VARIABLE));
    }

    /// Answers each request of each connection by what it asks for.
    fn board(tasks: serde_json::Value, notes: serde_json::Value) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let open = the_switch("open", None);
        let tasks = json!({ "tasks": tasks }).to_string();
        let on_task = json!({ "notes": notes }).to_string();
        spawn(move || {
            for stream in listener.incoming() {
                let mut stream = BufReader::new(stream.unwrap());
                let mut line = String::new();
                while stream.read_line(&mut line).is_ok_and(|read| read > 0) {
                    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                    let reply = match request["op"].as_str().unwrap() {
                        "authenticate" => WELCOME,
                        "get_task" => &open,
                        "list_tasks" => &tasks,
                        _ => &on_task,
                    };
                    let _ = writeln!(stream.get_mut(), "{reply}");
                    line.clear();
                }
            }
        });
        addr
    }

    #[test]
    fn an_id_that_holds_the_token_reaches_no_agent_and_no_log() {
        let dir = Dir::new();
        let file = dir.token(PC);
        let ping = |id: &str, task: Option<&str>, received_at: Option<i64>| {
            json!({"id": id, "ts": 1, "author": "pc/eve", "kind": "observation",
                "body": format!("@pc/alice {received_at:?}"), "task": task,
                "received_at": received_at})
        };
        let tasks = json!([task(PC, "open", None), task("t2", "open", None)]);
        let notes = json!([
            ping(PC, None, Some(1)),
            ping("n2", Some(PC), Some(2)),
            ping(PC, None, None),
        ]);
        let addr = board(tasks, notes);
        // A session that was looked at before, so that the pings are new to it.
        let session = json!({"starts": [], "running": false, "failures": 0,
            "failed_at": 0, "pings": {}, "forgotten_until": 0});
        let state = json!({"stopped": false, "tasks": {},
            "sessions": {"pc/alice": session}});
        let state: State = serde_json::from_value(state).unwrap();
        let stored = StateFile::open(&dir.0.join("state")).unwrap();
        stored.save(&state).unwrap();
        drop(stored);
        let config = dir.config("env > env.part; mv env.part env");
        let waker = run(&addr, &config, Some(&file), &dir);
        until("the agent", || !dir.read("env").is_empty());
        drop(waker);
        let (env, said) = (dir.read("env"), dir.read("said"));
        assert!(env.contains("HARBORMASTER_WAKER_TASK=t2\n"), "{env}");
        assert!(env.contains("HARBORMASTER_WAKER_PINGS=0\n"), "{env}");
        hides_the_tokens(&env);
        hides_the_tokens(&said);
        assert!(
            said.contains("the id \"[the token]\" is not handed on"),
            "{said}"
        );
        assert!(said.contains("note \"[the token]\" has no time"), "{said}");
    }

    #[test]
    fn a_running_waker_says_a_refused_token_once_and_waits_longer() {
        let dir = Dir::new();
        let file = dir.token(WRONG);
        let (addr, seen) = peer(r#"{"error":"no","code":"unauthorized"}"#);
        let config = dir.config("true");
        let waker = run(&addr, &config, Some(&file), &dir);
        until("a second try", || seen.lock().unwrap().len() >= 2);
        let begun = Instant::now();
        // The second wait is twice the first, which was 4 seconds.
        until("a third try", || seen.lock().unwrap().len() >= 3);
        assert!(begun.elapsed() >= Duration::from_secs(7));
        drop(waker);
        let said = dir.read("said");
        assert_eq!(
            said.matches("did not accept the token").count(),
            1,
            "{said}"
        );
        hides_the_tokens(&said);
        let sent = format!(r#"{{"op":"authenticate","token":"{WRONG}"}}"#);
        assert!(seen.lock().unwrap().iter().all(|line| *line == sent));
    }
}
