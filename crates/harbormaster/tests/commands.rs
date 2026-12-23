//! `harbormaster backup` and `harbormaster restore`, run as programs against real servers
//! on Turso, plain and MVCC, and on Postgres if `HARBORMASTER_TEST_PG_URL` is set.
//! `HM_KILL_ROUNDS` stretches the kill tests into a longer run.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewlog::{Note, Snapshot, Store, Task, connect};
use harbormaster::backup;
use serde_json::{Value, json};

const PROGRAM: &str = env!("CARGO_BIN_EXE_harbormaster");

static NEXT: AtomicU32 = AtomicU32::new(0);

fn unique(name: &str) -> String {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    format!("hm_cmd_{name}_{}_{n}", std::process::id())
}

/// A directory that goes away with the test.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(unique(name));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const KINDS: [&str; 3] = ["turso", "mvcc", "postgres"];

/// An empty database of its own.
struct Database {
    url: String,
    kind: &'static str,
    schema: Option<String>,
    dir: Dir,
}

impl Database {
    /// `None` for Postgres when the tests have none.
    fn new(kind: &'static str) -> Option<Self> {
        let dir = Dir::new(kind);
        let path = dir.file("crew.db");
        let (url, schema) = match kind {
            "turso" => (format!("turso://{path}"), None),
            "mvcc" => (format!("turso://{path}?mvcc"), None),
            _ => {
                let Ok(base) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
                    assert!(
                        std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
                        "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
                    );
                    eprintln!("skipping Postgres: HARBORMASTER_TEST_PG_URL is not set");
                    return None;
                };
                let schema = unique("s");
                psql(&base, &format!("CREATE SCHEMA {schema}"));
                let sep = if base.contains('?') { '&' } else { '?' };
                let url = format!("{base}{sep}options=-csearch_path%3D{schema}");
                (url, Some(schema))
            }
        };
        Some(Self {
            url,
            kind,
            schema,
            dir,
        })
    }

    fn all() -> impl Iterator<Item = Self> {
        KINDS.into_iter().filter_map(Self::new)
    }

    /// What is in the database now, read without a server.
    fn board(&self) -> Snapshot {
        run(async {
            let db = connect(&self.url).await.unwrap();
            db.migrate().await.unwrap();
            db.snapshot().await.unwrap()
        })
    }

    /// Whether anything was made in the database: a table, or for Turso its file.
    fn untouched(&self) -> bool {
        match &self.schema {
            None => self.dir.names().is_empty(),
            Some(schema) => {
                let base = std::env::var("HARBORMASTER_TEST_PG_URL").unwrap();
                let sql = format!("SELECT count(*) FROM pg_tables WHERE schemaname = '{schema}'");
                psql(&base, &sql) == "0"
            }
        }
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        if let Some(schema) = &self.schema {
            let base = std::env::var("HARBORMASTER_TEST_PG_URL").unwrap();
            psql(&base, &format!("DROP SCHEMA {schema} CASCADE"));
        }
    }
}

fn psql(base: &str, sql: &str) -> String {
    let psql = std::env::var("HARBORMASTER_TEST_PSQL").unwrap_or_else(|_| "psql".into());
    let out = Command::new(psql)
        .args([base, "-qAt", "-v", "ON_ERROR_STOP=1", "-c", sql])
        .output()
        .expect("run psql");
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    if !std::thread::panicking() {
        assert!(out.status.success(), "psql: {said}");
    }
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn run<T>(work: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(work)
}

struct Server {
    child: Child,
    addr: String,
}

impl Server {
    fn start(url: &str) -> Self {
        let mut child = Command::new(PROGRAM)
            .args([url, "127.0.0.1:0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        stderr.read_line(&mut line).unwrap();
        assert!(line.contains("listening"), "server said: {line:?}");
        let addr = line.trim().rsplit(' ').next().unwrap().to_owned();
        std::thread::spawn(move || std::io::copy(&mut stderr, &mut std::io::sink()));
        Self { child, addr }
    }

    fn kill9(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.kill9();
    }
}

struct Conn(BufReader<TcpStream>);

impl Conn {
    fn open(addr: &str) -> Self {
        let socket = TcpStream::connect(addr).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        Self(BufReader::new(socket))
    }

    fn try_ask(&mut self, request: &Value) -> std::io::Result<Value> {
        let request = format!("{request}\n");
        self.0.get_mut().write_all(request.as_bytes())?;
        let mut line = String::new();
        self.0.read_line(&mut line)?;
        serde_json::from_str(&line).map_err(std::io::Error::other)
    }

    fn ask(&mut self, request: &Value) -> Value {
        self.try_ask(request).unwrap()
    }
}

fn harbormaster(args: &[&str]) -> Output {
    Command::new(PROGRAM).args(args).output().unwrap()
}

fn said(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn succeeds(args: &[&str]) {
    let out = harbormaster(args);
    assert!(out.status.success(), "{args:?}: {}", said(&out));
}

/// Runs the command, which must exit 1, and returns what it said.
fn fails(args: &[&str]) -> String {
    let out = harbormaster(args);
    assert_eq!(out.status.code(), Some(1), "{args:?}: {}", said(&out));
    said(&out)
}

fn read(file: &str) -> Snapshot {
    backup::read(BufReader::new(std::fs::File::open(file).unwrap()))
        .unwrap()
        .snapshot
}

fn write(file: &str, board: &Snapshot) {
    let text: String = backup::lines(board, 5).map(Result::unwrap).collect();
    std::fs::write(file, text).unwrap();
}

/// `count` tasks with a brief and as many notes, of about 2 KB together.
fn large_board(count: usize) -> Snapshot {
    let mut board = Snapshot::default();
    for i in 0..count {
        let mut task = Task::new(format!("t{i:06}"), "work");
        task.brief = Some("b".repeat(1000));
        board.tasks.push(task);
        let note = Note::new(format!("n{i:06}"), 1, "ann", "handoff", "x".repeat(1000));
        board.notes.push(note);
    }
    board
}

/// The board with the numbers that a restore changes set to 0.
fn without_versions(mut board: Snapshot) -> Snapshot {
    for t in &mut board.tasks {
        if t.state == "open" || t.state == "claimed" {
            t.version = 0;
        }
    }
    board
}

fn rounds() -> u32 {
    std::env::var("HM_KILL_ROUNDS").map_or(6, |v| v.parse().unwrap())
}

/// A time below `limit` that differs from run to run.
fn some_time(limit: Duration) -> Duration {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    limit * (nanos / 1000 % 1000) / 1000
}

#[test]
fn a_board_moves_between_any_two_databases() {
    let files = Dir::new("files");
    for from in Database::all() {
        let server = Server::start(&from.url);
        let mut c = Conn::open(&server.addr);
        for id in ["open", "held", "over"] {
            c.ask(&json!({"op":"insert_task","id":id,"title":"é \"work\""}));
        }
        for id in ["held", "over"] {
            let request = json!({"op":"claim_task","id":id,"owner":"ann","expected_version":0});
            assert_eq!(c.ask(&request)["claimed"], true);
        }
        let note = json!({"op":"insert_note_fenced","id":"n1","ts":5,"author":"ann",
            "kind":"handoff","body":"line 1\r\nline 2","task":"over","owner":"ann","version":1});
        assert_eq!(c.ask(&note)["written"], true);
        c.ask(&json!({"op":"insert_note","id":"n2","ts":-5,"author":"","kind":"","body":""}));
        let finish =
            json!({"op":"finish_task","id":"over","owner":"ann","version":1,"outcome":"done"});
        assert_eq!(c.ask(&finish)["finished"], true);

        let file = files.file(from.kind);
        succeeds(&["backup", &server.addr, &file]);
        drop(server);
        let board = from.board();
        assert_eq!((board.tasks.len(), board.notes.len()), (3, 2));
        assert_eq!(read(&file), board, "{}", from.kind);

        for to in Database::all() {
            succeeds(&["restore", &file, &to.url]);
            let restored = to.board();
            for (t, before) in restored.tasks.iter().zip(&board.tasks) {
                if t.id == "over" {
                    assert_eq!(t.version, before.version);
                } else {
                    assert!(t.version > 1_000_000_000_000, "{}: {}", t.id, t.version);
                }
            }
            assert_eq!(
                without_versions(restored),
                without_versions(board.clone()),
                "{} to {}",
                from.kind,
                to.kind
            );

            // The server runs on it, and the old holder has to start again.
            let server = Server::start(&to.url);
            let mut c = Conn::open(&server.addr);
            let release = json!({"op":"release_task","id":"held","owner":"ann","version":1});
            assert_eq!(c.ask(&release)["released"], false);
            let version = c.ask(&json!({"op":"get_task","id":"open"}))["task"]["version"].clone();
            let claim =
                json!({"op":"claim_task","id":"open","owner":"bob","expected_version":version});
            assert_eq!(c.ask(&claim)["claimed"], true);
        }
    }
    assert_eq!(files.names().len(), Database::all().count());
}

/// Finishes task after task and writes the note of each once it is finished.
fn finish_then_note(addr: &str, stop: &AtomicBool) {
    let mut c = Conn::open(addr);
    for i in 0.. {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let id = format!("d{i}");
        for request in [
            json!({"op":"insert_task","id":id,"title":"x"}),
            json!({"op":"claim_task","id":id,"owner":"ann","expected_version":0}),
            json!({"op":"finish_task","id":id,"owner":"ann","version":1,"outcome":"done"}),
            json!({"op":"insert_note","id":id,"ts":1,"author":"ann","kind":"k","body":"b"}),
        ] {
            assert!(c.ask(&request)["error"].is_null());
        }
    }
}

/// `crewlog/tests/snapshot.rs` explains why these counts show one moment.
#[test]
fn backups_taken_while_the_server_writes_show_one_moment() {
    let files = Dir::new("files");
    for db in Database::all() {
        succeeds(&[
            "restore",
            &{
                let file = files.file(&format!("start-{}", db.kind));
                write(&file, &large_board(300));
                file
            },
            &db.url,
        ]);
        let server = Server::start(&db.url);
        let stop = AtomicBool::new(false);
        std::thread::scope(|threads| {
            let writer = threads.spawn(|| finish_then_note(&server.addr, &stop));
            for i in 0..8 {
                let file = files.file(&format!("{}-{i}", db.kind));
                succeeds(&["backup", &server.addr, &file]);
                let board = read(&file);
                let ids = |ids: Vec<&String>| ids.into_iter().cloned().collect::<HashSet<_>>();
                let done = board.tasks.iter().filter(|t| t.state == "done");
                let done = ids(done.map(|t| &t.id).collect());
                let notes = board.notes.iter().filter(|n| n.id.starts_with('d'));
                let notes = ids(notes.map(|n| &n.id).collect());
                assert!(notes.is_subset(&done), "{}", db.kind);
                assert!(done.len() - notes.len() <= 1, "{}", db.kind);
            }
            stop.store(true, Ordering::Relaxed);
            writer.join().unwrap();
        });
    }
}

#[test]
fn an_existing_file_is_not_overwritten() {
    let dir = Dir::new("exists");
    let server = Server::start("turso://:memory:");
    for (name, says) in [
        ("board", "already exists"),
        ("board.partial", "is in the way"),
    ] {
        std::fs::write(dir.file(name), "mine").unwrap();
        let error = fails(&["backup", &server.addr, &dir.file("board")]);
        assert!(error.contains(says), "{error}");
        assert_eq!(dir.names(), [name]);
        assert_eq!(std::fs::read_to_string(dir.file(name)).unwrap(), "mine");
        std::fs::remove_file(dir.file(name)).unwrap();
    }
    succeeds(&["backup", &server.addr, &dir.file("board")]);
    let error = fails(&["backup", &server.addr, &dir.file("board")]);
    assert!(error.contains("already exists"), "{error}");
}

#[cfg(unix)]
#[test]
fn only_the_owner_can_read_the_file() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Dir::new("mode");
    let server = Server::start("turso://:memory:");
    let file = dir.file("board");
    let out = Command::new("sh")
        .args(["-c", "umask 0; exec \"$0\" backup \"$1\" \"$2\""])
        .args([PROGRAM, &server.addr, &file])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", said(&out));
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// Answers one connection with `reply`, then closes it.
fn fake_server(reply: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut request = String::new();
        BufReader::new(socket.try_clone().unwrap())
            .read_line(&mut request)
            .unwrap();
        assert_eq!(request, "{\"op\":\"backup\"}\n");
        socket.write_all(&reply).unwrap();
    });
    addr
}

#[test]
fn a_reply_that_is_not_a_whole_backup_leaves_no_file() {
    let dir = Dir::new("reply");
    let whole: String = backup::lines(&large_board(3), 5)
        .map(Result::unwrap)
        .collect();
    let half = whole.as_bytes()[..whole.len() / 2].to_vec();
    let changed = whole.replacen('x', "y", 1).into_bytes();
    for (reply, says) in [
        (Vec::new(), "without an answer"),
        (half, "cut off"),
        (changed, "damaged"),
        (
            b"{\"error\":\"bad request: unknown variant `backup`\"}\n".to_vec(),
            "the server refused: bad request: unknown variant `backup`",
        ),
        (
            b"HTTP/1.1 400 Bad Request\r\n".to_vec(),
            "not a harbormaster backup",
        ),
    ] {
        let error = fails(&["backup", &fake_server(reply), &dir.file("board")]);
        assert!(error.contains(says), "{error}");
        assert!(dir.names().is_empty(), "{says}: {:?}", dir.names());
    }
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    let error = fails(&["backup", &closed, &dir.file("board")]);
    assert!(error.contains(&format!("cannot reach {closed}")), "{error}");
    assert!(dir.names().is_empty());
}

#[cfg(unix)]
#[test]
fn a_full_disk_leaves_no_file() {
    let dir = Dir::new("full");
    let whole: String = backup::lines(&large_board(100), 5)
        .map(Result::unwrap)
        .collect();
    // A limit on the size of a file stands in for a full disk.
    let out = Command::new("sh")
        .args([
            "-c",
            "trap '' XFSZ; ulimit -f 64; exec \"$0\" backup \"$1\" \"$2\"",
        ])
        .args([
            PROGRAM,
            &fake_server(whole.into_bytes()),
            &dir.file("board"),
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(said(&out).contains("cannot write"), "{}", said(&out));
    assert!(dir.names().is_empty(), "{:?}", dir.names());
}

/// On Turso only: for Postgres it is the database server's disk that would be full.
#[cfg(unix)]
#[test]
fn a_restore_onto_a_full_disk_can_run_again_once_there_is_room() {
    let files = Dir::new("files");
    let file = files.file("board");
    let board = large_board(1500);
    write(&file, &board);
    for kind in ["turso", "mvcc"] {
        let db = Database::new(kind).unwrap();
        let out = Command::new("sh")
            .args([
                "-c",
                "trap '' XFSZ; ulimit -f 1024; exec \"$0\" restore \"$1\" \"$2\"",
            ])
            .args([PROGRAM, &file, &db.url])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{kind}: {}", said(&out));
        succeeds(&["restore", &file, &db.url]);
        assert_eq!(without_versions(db.board()), board, "{kind}");
    }
}

#[test]
fn a_damaged_file_is_refused_before_the_database_is_touched() {
    let dir = Dir::new("damaged");
    let file = dir.file("board");
    write(&file, &large_board(3));
    let good = std::fs::read_to_string(&file).unwrap();
    let schema = format!("\"schema\":{}", crewlog::SCHEMA_NUMBER);
    for (text, says) in [
        (good[..good.len() - 1].to_owned(), "cut off"),
        (good.replacen('x', "y", 1), "damaged"),
        (good.replacen(&schema, "\"schema\":99", 1), "schema 99"),
        (good.replacen("\"format\":1", "\"format\":2", 1), "format 2"),
        (String::new(), "cut off"),
    ] {
        std::fs::write(&file, text).unwrap();
        for db in Database::all() {
            let error = fails(&["restore", &file, &db.url]);
            assert!(error.contains(says), "{error}");
            assert!(db.untouched(), "{}: {says}", db.kind);
        }
    }
    let error = fails(&["restore", &dir.file("none"), "turso://:memory:"]);
    assert!(error.contains("cannot read"), "{error}");
}

#[test]
fn a_database_in_use_or_not_empty_is_refused() {
    let dir = Dir::new("in-use");
    let file = dir.file("board");
    write(&file, &large_board(3));
    for db in Database::all() {
        let server = Server::start(&db.url);
        let mut c = Conn::open(&server.addr);
        fails(&["restore", &file, &db.url]);
        assert_eq!(c.ask(&json!({"op":"count_notes"})), json!({"count":0}));
        c.ask(&json!({"op":"insert_task","id":"mine","title":"x"}));
        drop((c, server));
        let error = fails(&["restore", &file, &db.url]);
        assert!(
            error.contains("not empty: it has 1 task and 0 notes"),
            "{error}"
        );
        let board = db.board();
        assert_eq!(
            (board.tasks.len(), board.notes.len()),
            (1, 0),
            "{}",
            db.kind
        );
    }
}

/// The log of a database that was moved away could be read into the new one.
#[test]
fn a_new_turso_file_beside_an_old_log_is_refused() {
    let files = Dir::new("files");
    let file = files.file("board");
    write(&file, &large_board(1));
    for (old, option) in [
        ("crew.db-wal", ""),
        ("crew.db-log", ""),
        ("crew.db-log", "?mvcc"),
    ] {
        let dir = Dir::new("old-log");
        std::fs::write(dir.file(old), "old").unwrap();
        let url = format!("turso://{}{option}", dir.file("crew.db"));
        let error = fails(&["restore", &file, &url]);
        assert!(error.contains(&dir.file(old)), "{error}");
        assert_eq!(dir.names(), [old]);
        std::fs::remove_file(dir.file(old)).unwrap();
        succeeds(&["restore", &file, &url]);
    }
}

/// How a backup is checked without a database to spare.
#[test]
fn a_restore_into_memory_leaves_nothing_behind() {
    let dir = Dir::new("memory");
    let file = dir.file("board");
    write(&file, &large_board(3));
    let out = harbormaster(&["restore", &file, "turso://:memory:"]);
    assert!(out.status.success(), "{}", said(&out));
    let told = String::from_utf8(out.stdout).unwrap();
    assert!(told.contains("3 tasks and 3 notes"), "{told}");
    assert_eq!(dir.names(), ["board"]);
}

#[test]
fn a_wrong_command_line_exits_2_and_does_nothing() {
    let dir = Dir::new("usage");
    let file = dir.file("board");
    for args in [
        &[][..],
        &["backup"],
        &["backup", "127.0.0.1:1"],
        &["backup", "127.0.0.1:1", &file, "more"],
        &["restore", &file],
        &["restore", &file, "turso://:memory:", "more"],
        &["turso://:memory:"],
    ] {
        let out = harbormaster(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", said(&out));
        for line in ["harbormaster backup <", "harbormaster restore <"] {
            assert!(said(&out).contains(line), "{}", said(&out));
        }
    }
    assert!(dir.names().is_empty());
}

/// Wherever the kill comes, the database is empty or has the whole board, and an empty
/// one takes the restore again.
#[test]
fn a_restore_killed_at_any_moment_leaves_all_or_nothing() {
    let files = Dir::new("files");
    let file = files.file("board");
    let board = large_board(1500);
    write(&file, &board);
    for kind in KINDS {
        let Some(timed) = Database::new(kind) else {
            continue;
        };
        let started = std::time::Instant::now();
        succeeds(&["restore", &file, &timed.url]);
        let whole = started.elapsed();
        drop(timed);
        let mut empty = 0;
        for round in 0..rounds() {
            let db = Database::new(kind).unwrap();
            let mut child = Command::new(PROGRAM)
                .args(["restore", &file, &db.url])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let after = some_time(whole);
            std::thread::sleep(after);
            let _ = child.kill();
            let killed = !child.wait().unwrap().success();
            let left = harbormaster(&["restore", &file, &db.url]);
            if left.status.success() {
                empty += 1;
                assert!(
                    killed,
                    "{kind}: a restore that said it was done left nothing"
                );
            } else {
                let error = said(&left);
                assert!(
                    error.contains("it has 1500 tasks and 1500 notes"),
                    "{kind}, round {round}, killed after {after:?}: {error}"
                );
            }
            assert_eq!(
                without_versions(db.board()),
                board,
                "{kind}, killed after {after:?}"
            );
        }
        eprintln!("{kind}: {empty} of {} kills left it empty", rounds());
    }
}

/// Kills the backup command in half of the rounds and the server in the others.
#[test]
fn a_backup_killed_at_any_moment_leaves_no_bad_file() {
    let files = Dir::new("files");
    let start = files.file("start");
    let board = large_board(1500);
    write(&start, &board);
    for db in Database::all() {
        succeeds(&["restore", &start, &db.url]);
        let mut server = Server::start(&db.url);
        let started = std::time::Instant::now();
        succeeds(&["backup", &server.addr, &files.file(db.kind)]);
        let whole = started.elapsed();
        for round in 0..rounds() {
            let dir = Dir::new("killed");
            let file = dir.file("board");
            let mut child = Command::new(PROGRAM)
                .args(["backup", &server.addr, &file])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            std::thread::sleep(some_time(whole));
            if round % 2 == 0 {
                let _ = child.kill();
            } else {
                server.kill9();
            }
            let done = child.wait().unwrap().success();
            if round % 2 == 1 {
                server = Server::start(&db.url);
            }
            assert!(!done || Path::new(&file).exists(), "{}", db.kind);
            if Path::new(&file).exists() {
                assert_eq!(without_versions(read(&file)), board, "{}", db.kind);
            } else if round % 2 == 1 {
                assert!(dir.names().is_empty(), "{:?}", dir.names());
            }
        }
    }
}

/// The reply is the only one with more than one line, and the connection goes on.
#[test]
fn the_backup_request_answers_with_the_file_itself() {
    let server = Server::start("turso://:memory:");
    let mut c = Conn::open(&server.addr);
    c.ask(&json!({"op":"insert_task","id":"t","title":"work"}));
    let mut text = String::new();
    c.0.get_mut().write_all(b"{\"op\":\"backup\"}\n").unwrap();
    for _ in 0..3 {
        c.0.read_line(&mut text).unwrap();
    }
    let board = backup::read(text.as_bytes()).unwrap().snapshot;
    assert_eq!(board.tasks[0].id, "t");
    assert_eq!(c.ask(&json!({"op":"count_notes"})), json!({"count":0}));
    let mut rest = Vec::new();
    c.0.get_mut().shutdown(std::net::Shutdown::Write).unwrap();
    c.0.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty());
}
