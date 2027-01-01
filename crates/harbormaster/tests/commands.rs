//! The commands of `harbormaster`, run as programs against real servers on Turso, plain and
//! MVCC, and on Postgres if `HARBORMASTER_TEST_PG_URL` is set.
//! `HM_KILL_ROUNDS` stretches the kill tests into a longer run.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewlog::{
    Failure, FailureEvent, Lesson, NewTask, Note, RepoLimit, Snapshot, Store, Task, connect,
};
use harbormaster::backup::{self, Backup};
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

    /// The path of a Turso database.
    fn file(&self) -> Option<PathBuf> {
        let path = self.dir.0.join("crew.db");
        self.schema.is_none().then_some(path)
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
        Self::start_with_temp(url, &std::env::temp_dir())
    }

    /// A server that makes its temporary files in `temp`.
    fn start_with_temp(url: &str, temp: &Path) -> Self {
        let mut program = Command::new(PROGRAM);
        program.args([url, "127.0.0.1:0"]);
        Self::from(program.envs(["TMPDIR", "TMP", "TEMP"].map(|name| (name, temp))))
    }

    fn from(program: &mut Command) -> Self {
        let mut child = program.stderr(Stdio::piped()).spawn().unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut said = String::new();
        while !said.contains("listening on ") && stderr.read_line(&mut said).unwrap() > 0 {}
        assert!(said.contains("listening"), "server said: {said:?}");
        let addr = said.trim().rsplit(' ').next().unwrap().to_owned();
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

fn read_backup(file: &str) -> Backup {
    backup::read(BufReader::new(std::fs::File::open(file).unwrap())).unwrap()
}

fn read(file: &str) -> Snapshot {
    read_backup(file).snapshot
}

fn write(file: &str, board: &Snapshot) {
    write_taken_at(file, board, 5);
}

fn write_taken_at(file: &str, board: &Snapshot, taken_at: i64) {
    let text: String = backup::lines(board, taken_at).map(Result::unwrap).collect();
    std::fs::write(file, text).unwrap();
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    since.as_secs().try_into().unwrap()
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

/// Failures that the server records itself and what clients send about them, through the real
/// programs.
#[test]
fn failures_events_and_lessons_move_between_any_two_databases() {
    let files = Dir::new("files");
    let asks = [
        json!({"op":"list_failures"}),
        json!({"op":"get_failure","id":"f1"}),
        json!({"op":"get_lesson","id":"l1"}),
        json!({"op":"list_lessons","repo":"web"}),
    ];
    let event = json!({"op":"add_failure_event","id":"e1","failure":"f1","what":"solved",
        "author":"bob","result":"é"});
    for from in Database::all() {
        let server = Server::start(&from.url);
        let mut c = Conn::open(&server.addr);
        c.ask(&json!({"op":"insert_task","id":"t1","title":"x"}));
        let claim = json!({"op":"claim_task","id":"t1","owner":"ann","expected_version":0});
        assert_eq!(c.ask(&claim)["claimed"], true);
        let finish =
            json!({"op":"finish_task","id":"t1","owner":"ann","version":1,"outcome":"failed"});
        assert_eq!(c.ask(&finish)["finished"], true);
        let own = c.ask(&asks[0])["failures"][0]["id"].take();
        for request in [
            json!({"op":"report_failure","id":"f1","task":"t1","claim_version":1,"kind":"test",
                "author":"ann","summary":"broke\nhere","start_commit":"abc","fingerprint":"beef",
                "files":[{"name":"é.rs","hash":"h","size":3}],"parent":own}),
            event.clone(),
            json!({"op":"propose_lesson","id":"l1","failure":"f1","repo":"web","paths":["é.rs"],
                "text":"Wait \"30\" seconds.","test":"a_test"}),
        ] {
            assert_eq!(c.ask(&request), json!({"ok":true}), "{}", from.kind);
        }
        // A claim that lapses records a failure of its own (ADR 9013).
        c.ask(&json!({"op":"insert_task","id":"t2","title":"x"}));
        let claim = json!({"op":"claim_task","id":"t2","owner":"ann","expected_version":0,
            "ttl":0});
        assert_eq!(c.ask(&claim)["claimed"], true, "{}", from.kind);
        let cancel = json!({"op":"cancel_task","id":"t2","expected_version":1});
        assert_eq!(c.ask(&cancel)["cancelled"], true, "{}", from.kind);
        let before = asks.each_ref().map(|ask| c.ask(ask));
        assert_eq!(before[0]["failures"].as_array().unwrap().len(), 3);

        let file = files.file(from.kind);
        succeeds(&["backup", &server.addr, &file]);
        drop(server);
        let board = from.board();
        assert_eq!((board.failures.len(), board.lessons.len()), (3, 1));
        assert!(
            board.failures.iter().any(|f| f.kind == "lapsed"),
            "{}",
            from.kind
        );
        assert_eq!(board.failure_events.len(), 1);
        assert_eq!(read(&file), board, "{}", from.kind);

        for to in Database::all() {
            succeeds(&["restore", &file, &to.url]);
            let restored = to.board();
            let which = format!("{} to {}", from.kind, to.kind);
            assert_eq!(restored.failure_events, board.failure_events, "{which}");
            let server = Server::start(&to.url);
            let mut c = Conn::open(&server.addr);
            assert_eq!(asks.each_ref().map(|ask| c.ask(ask)), before, "{which}");
            // Sent again, it is still stored once with its first time.
            assert_eq!(c.ask(&event), json!({"ok":true}), "{which}");
            drop(server);
            assert_eq!(to.board(), restored, "{which}");
        }
    }
}

/// Every field that a request can set, through the real programs. Whoever got no answer to
/// the first request may send it again to the restored board.
#[test]
fn a_created_task_comes_back_whole_and_asking_for_it_again_is_still_safe() {
    let files = Dir::new("files");
    let create = json!({"op":"create_task","id":"t1","title":"fix it","created_by":"pc/lead",
        "brief":"Run it.\r\nThen fix \"é\".","repo":"org/app","assignee":"pc/alice"});
    let get = json!({"op":"get_task","id":"t1"});
    for from in Database::all() {
        let server = Server::start(&from.url);
        let mut c = Conn::open(&server.addr);
        assert_eq!(c.ask(&create), json!({"created":true}));
        let mut task = c.ask(&get);
        for field in ["title", "created_by", "brief", "repo", "assignee"] {
            assert_eq!(task["task"][field], create[field], "{field}");
        }
        let file = files.file(from.kind);
        succeeds(&["backup", &server.addr, &file]);
        drop(server);

        for to in Database::all() {
            succeeds(&["restore", &file, &to.url]);
            let server = Server::start(&to.url);
            let mut c = Conn::open(&server.addr);
            let restored = c.ask(&get);
            // The one field that a restore changes.
            task["task"]["version"] = restored["task"]["version"].clone();
            assert_eq!(restored, task, "{} to {}", from.kind, to.kind);
            assert_eq!(c.ask(&create), json!({"created":false}), "{}", to.kind);
            assert_eq!(c.ask(&get), restored, "{}", to.kind);
        }
    }
}

/// The links are made in the store, without the server.
#[test]
fn tasks_that_wait_for_others_move_between_any_two_databases() {
    let files = Dir::new("files");
    for from in Database::all() {
        run(async {
            let db = connect(&from.url).await.unwrap();
            db.migrate().await.unwrap();
            let blockers = [
                ("a", vec![]),
                ("b", vec![]),
                ("c", vec!["a", "b"]),
                ("d", vec!["c"]),
            ];
            for (id, blockers) in blockers {
                let mut new = NewTask::new(id, "work", "lead");
                new.blocked_by = blockers.into_iter().map(str::to_owned).collect();
                assert!(db.create_task(&new, 5).await.unwrap().created);
            }
        });
        let board = from.board();
        assert_eq!(board.links.len(), 3, "{}", from.kind);

        let file = files.file(from.kind);
        let server = Server::start(&from.url);
        succeeds(&["backup", &server.addr, &file]);
        drop(server);
        assert_eq!(read(&file), board, "{}", from.kind);

        for to in Database::all() {
            succeeds(&["restore", &file, &to.url]);
            assert_eq!(
                without_versions(to.board()),
                without_versions(board.clone()),
                "{} to {}",
                from.kind,
                to.kind
            );
            let server = Server::start(&to.url);
            let mut c = Conn::open(&server.addr);
            let waiting = c.ask(&json!({"op":"list_tasks","state":"waiting"}));
            let ids: Vec<_> = (0..3).map(|i| &waiting["tasks"][i]["id"]).collect();
            assert_eq!(
                json!(ids),
                json!(["c", "d", null]),
                "{} to {}",
                from.kind,
                to.kind
            );
        }
    }
}

#[test]
fn links_made_by_requests_move_between_databases_and_can_be_taken_away() {
    let files = Dir::new("files");
    for from in Database::all() {
        let server = Server::start(&from.url);
        let mut c = Conn::open(&server.addr);
        for (id, blockers) in [
            ("a", json!([])),
            ("b", json!([])),
            ("c", json!(["b", "a"])),
            ("d", json!(["c"])),
        ] {
            let create = json!({"op":"create_task","id":id,"title":"work","created_by":"lead",
                "blocked_by":blockers});
            assert_eq!(c.ask(&create), json!({"created":true}), "{}", from.kind);
        }
        let file = files.file(from.kind);
        succeeds(&["backup", &server.addr, &file]);
        drop(server);
        let board = from.board();
        assert_eq!(board.links.len(), 3, "{}", from.kind);
        assert_eq!(read(&file), board, "{}", from.kind);

        for to in Database::all() {
            let at = format!("{} to {}", from.kind, to.kind);
            succeeds(&["restore", &file, &to.url]);
            assert_eq!(
                without_versions(to.board()),
                without_versions(board.clone()),
                "{at}"
            );
            let server = Server::start(&to.url);
            let mut c = Conn::open(&server.addr);
            let waiting = c.ask(&json!({"op":"list_tasks","state":"waiting"}));
            let ids: Vec<_> = (0..3).map(|i| &waiting["tasks"][i]["id"]).collect();
            assert_eq!(json!(ids), json!(["c", "d", null]), "{at}");

            let claim = json!({"op":"claim_task","id":"c","owner":"ann",
                "expected_version":waiting["tasks"][0]["version"]});
            let says = "c is waiting for a (open), b (open)";
            let refused = json!({"error":says,"code":"waiting"});
            assert_eq!(c.ask(&claim), refused, "{at}");
            for blocker in ["a", "b"] {
                let remove = json!({"op":"remove_blocker","id":"c","blocker":blocker});
                assert_eq!(c.ask(&remove), json!({"removed":true}), "{at}");
            }
            assert_eq!(c.ask(&claim)["claimed"], true, "{at}");
        }
    }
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

/// Ends the writer when it is dropped, so that a check that fails does not wait for ever.
struct Stops<'a>(&'a AtomicBool);

impl Drop for Stops<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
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
            let stops = Stops(&stop);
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
            drop(stops);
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

#[test]
fn an_existing_file_is_refused_before_the_server_is_asked() {
    let dir = Dir::new("exists-first");
    let file = dir.file("board");
    std::fs::write(&file, "mine").unwrap();
    // Nothing can listen on port 0.
    let error = fails(&["backup", "127.0.0.1:0", &file]);
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
}

#[test]
fn a_file_that_comes_while_the_backup_runs_is_not_overwritten() {
    let dir = Dir::new("late");
    let file = dir.file("board");
    let whole: String = backup::lines(&large_board(1), 5)
        .map(Result::unwrap)
        .collect();
    let late = file.clone();
    let come = move || std::fs::write(late, "mine").unwrap();
    let addr = fake_server_that(come, whole.into_bytes());
    let error = fails(&["backup", &addr, &file]);
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(dir.names(), ["board"]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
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

/// A kill leaves the directory, and the database in it can be read by everyone.
#[cfg(unix)]
#[test]
fn only_the_owner_can_open_the_directory_of_a_restore() {
    use std::os::unix::fs::PermissionsExt;

    let files = Dir::new("files");
    let file = files.file("board");
    write(&file, &large_board(1500));
    let db = Database::new("turso").unwrap();
    let mut child = Command::new("sh")
        .args(["-c", "umask 0; exec \"$0\" restore \"$1\" \"$2\""])
        .args([PROGRAM, &file, &db.url])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let building = db.dir.file("crew.db.restoring");
    wait_for(&building);
    child.kill().unwrap();
    child.wait().unwrap();
    let mode = std::fs::metadata(&building).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

/// A directory that can be written but not read, and so not synced, until this is dropped.
#[cfg(unix)]
struct Unreadable<'a>(&'a Path);

#[cfg(unix)]
impl<'a> Unreadable<'a> {
    /// `None` for a user who can read every directory.
    fn new(dir: &'a Dir) -> Option<Self> {
        let made = Self(&dir.0);
        made.set_mode(0o300).unwrap();
        if std::fs::File::open(&dir.0).is_ok() {
            eprintln!("skipping: this user can read every directory");
            return None;
        }
        Some(made)
    }

    fn set_mode(&self, mode: u32) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(mode))
    }
}

#[cfg(unix)]
impl Drop for Unreadable<'_> {
    fn drop(&mut self) {
        let _ = self.set_mode(0o700);
    }
}

#[cfg(unix)]
#[test]
fn a_directory_that_cannot_be_synced_is_told_apart_from_a_failed_write() {
    let files = Dir::new("files");
    let start = files.file("start");
    write(&start, &large_board(3));
    let server = Server::start("turso://:memory:");
    let dir = Dir::new("unsynced");
    let Some(unreadable) = Unreadable::new(&dir) else {
        return;
    };
    let (file, database) = (dir.file("board"), dir.file("crew.db"));
    let errors = [
        fails(&["backup", &server.addr, &file]),
        fails(&["restore", &start, &format!("turso://{database}")]),
    ];
    drop(unreadable);
    for (error, file) in errors.iter().zip([&file, &database]) {
        assert!(error.contains(&format!("{file} is whole")), "{error}");
        assert!(!error.contains("cannot write"), "{error}");
    }
    assert_eq!(dir.names(), ["board", "crew.db"]);
    assert_eq!(read(&file), Snapshot::default());
    let error = fails(&["restore", &start, &format!("turso://{database}")]);
    assert!(error.contains("3 tasks and 3 notes"), "{error}");
}

/// The board is there, so what the clocks do to the next restore counts all the same.
#[cfg(unix)]
#[test]
fn the_clock_warning_comes_even_if_the_directory_cannot_be_synced() {
    let files = Dir::new("files");
    let start = files.file("start");
    write_taken_at(&start, &large_board(3), now() + 100_000);
    let dir = Dir::new("unsynced");
    let Some(_unreadable) = Unreadable::new(&dir) else {
        return;
    };
    let url = format!("turso://{}", dir.file("crew.db"));
    let error = fails(&["restore", &start, &url]);
    assert!(error.contains("crew.db is whole"), "{error}");
    assert!(error.contains("the same versions"), "{error}");
}

/// Answers one connection with `reply`, then closes it.
fn fake_server(reply: Vec<u8>) -> String {
    fake_server_that(|| {}, reply)
}

/// Does `first` once it has the request, and then answers with `reply`.
fn fake_server_that(first: impl FnOnce() + Send + 'static, reply: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut request = String::new();
        BufReader::new(socket.try_clone().unwrap())
            .read_line(&mut request)
            .unwrap();
        assert_eq!(request, "{\"op\":\"backup\"}\n");
        first();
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

/// Only somebody who changes the database by hand stores this state, which a restore refuses.
/// So it is said while the board is still there, not when the backup is needed.
#[test]
fn a_board_that_no_restore_takes_is_not_backed_up() {
    let dir = Dir::new("stored-waiting");
    let mut board = large_board(1);
    board.tasks[0].state = "waiting".into();
    let sent: String = backup::lines(&board, 5).map(Result::unwrap).collect();
    let error = fails(&[
        "backup",
        &fake_server(sent.into_bytes()),
        &dir.file("board"),
    ]);
    assert!(
        error.contains("the task \"t000000\" has the state `waiting`"),
        "{error}"
    );
    assert!(dir.names().is_empty(), "{:?}", dir.names());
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
        assert!(db.untouched(), "{kind}: {:?}", db.dir.names());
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

/// The directory is somebody's own: without a path, `.restoring` is no name of a restore.
#[test]
fn a_database_url_without_a_path_is_refused_before_anything_is_cleared() {
    let dir = Dir::new("no-path");
    let file = dir.file("board");
    write(&file, &large_board(1));
    let theirs = dir.0.join(".restoring/board.db");
    std::fs::create_dir(dir.0.join(".restoring")).unwrap();
    std::fs::write(&theirs, "mine").unwrap();
    for url in ["turso://", "sqlite://", "turso://?mvcc"] {
        let out = Command::new(PROGRAM)
            .current_dir(&dir.0)
            .args(["restore", &file, url])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{url}: {}", said(&out));
        assert!(
            said(&out).contains("has no database path"),
            "{url}: {}",
            said(&out)
        );
        assert_eq!(std::fs::read(&theirs).unwrap(), b"mine", "{url}");
    }
}

/// `./` with the ending of a restore is `./.restoring`, which is somebody's own here.
#[test]
fn a_database_url_that_names_a_directory_is_refused_before_anything_is_cleared() {
    let dir = Dir::new("directory-path");
    let file = dir.file("board");
    write(&file, &large_board(1));
    let theirs = dir.0.join(".restoring/board.db");
    std::fs::create_dir(dir.0.join(".restoring")).unwrap();
    std::fs::write(&theirs, "mine").unwrap();
    for url in ["turso://./", "turso://./?mvcc", "sqlite://./", "turso://."] {
        let out = Command::new(PROGRAM)
            .current_dir(&dir.0)
            .args(["restore", &file, url])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{url}: {}", said(&out));
        assert!(
            said(&out).contains("names a directory"),
            "{url}: {}",
            said(&out)
        );
        assert_eq!(std::fs::read(&theirs).unwrap(), b"mine", "{url}");
    }
}

/// A restore clears its directory, so it must not follow a link to another one.
#[cfg(unix)]
#[test]
fn a_restoring_link_is_refused_before_anything_is_cleared() {
    let files = Dir::new("files");
    let file = files.file("board");
    write(&file, &large_board(1));
    for kind in ["turso", "mvcc"] {
        let db = Database::new(kind).unwrap();
        let elsewhere = Dir::new("elsewhere");
        let theirs = elsewhere.file("board.db");
        std::fs::write(&theirs, "mine").unwrap();
        let link = db.dir.file("crew.db.restoring");
        std::os::unix::fs::symlink(&elsewhere.0, &link).unwrap();
        let error = fails(&["restore", &file, &db.url]);
        assert!(error.contains("is a link or a file"), "{kind}: {error}");
        assert_eq!(std::fs::read(&theirs).unwrap(), b"mine", "{kind}");
        assert_eq!(elsewhere.names(), ["board.db"], "{kind}");
        assert!(Path::new(&link).is_symlink(), "{kind}");
        assert!(!db.dir.0.join("crew.db").exists(), "{kind}");
    }
}

/// Opening the lock must neither follow a link nor empty a file.
#[cfg(unix)]
#[test]
fn a_link_named_lock_is_refused_and_no_file_is_emptied() {
    let files = Dir::new("files");
    let file = files.file("board");
    write(&file, &large_board(1));
    for kind in ["turso", "mvcc"] {
        let db = Database::new(kind).unwrap();
        let dir = db.dir.file("crew.db.restoring");
        std::fs::create_dir(&dir).unwrap();
        let lock = Path::new(&dir).join("lock");
        let elsewhere = Dir::new("elsewhere");
        let theirs = elsewhere.file("theirs");
        std::fs::write(&theirs, "mine").unwrap();
        for target in [theirs.clone(), elsewhere.file("nothing")] {
            std::os::unix::fs::symlink(target, &lock).unwrap();
            let error = fails(&["restore", &file, &db.url]);
            assert!(error.contains("lock is a link"), "{kind}: {error}");
            assert_eq!(std::fs::read(&theirs).unwrap(), b"mine", "{kind}");
            assert_eq!(elsewhere.names(), ["theirs"], "{kind}");
            assert!(lock.is_symlink(), "{kind}");
            assert!(!db.dir.0.join("crew.db").exists(), "{kind}");
            std::fs::remove_file(&lock).unwrap();
        }
        std::fs::hard_link(&theirs, &lock).unwrap();
        succeeds(&["restore", &file, &db.url]);
        assert_eq!(std::fs::read(&theirs).unwrap(), b"mine", "{kind}");
    }
}

/// A link to a database that is not there yet is a normal way to set one up (ADR 0084).
#[cfg(unix)]
#[test]
fn a_new_database_behind_a_link_is_restored_where_the_link_leads() {
    let files = Dir::new("files");
    let file = files.file("board");
    let board = large_board(3);
    write(&file, &board);
    for (kind, option) in [("turso", ""), ("mvcc", "?mvcc")] {
        let dir = Dir::new(&format!("link-{kind}"));
        let link = dir.file("link.db");
        std::os::unix::fs::symlink("crew.db", &link).unwrap();
        let url = format!("turso://{link}{option}");
        succeeds(&["restore", &file, &url]);
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        let restored = run(async {
            let db = connect(&url).await.unwrap();
            db.migrate().await.unwrap();
            db.snapshot().await.unwrap()
        });
        assert_eq!(without_versions(restored), board, "{kind}");
        let left = dir.names();
        assert!(left.contains(&"crew.db".to_owned()), "{kind}: {left:?}");
        assert!(
            !left.iter().any(|name| name.ends_with(".restoring")),
            "{kind}: {left:?}"
        );
    }
}

/// Through a link to a missing database, the WAL would lie beside the link and the other
/// log beside the database.
#[cfg(unix)]
#[test]
fn a_restore_through_a_link_is_refused_beside_an_old_log() {
    let files = Dir::new("files");
    let file = files.file("board");
    write(&file, &large_board(1));
    for (old, option) in [
        ("link.db-wal", ""),
        ("link.db-wal", "?mvcc"),
        ("crew.db-log", "?mvcc"),
    ] {
        let dir = Dir::new("old-log-link");
        let link = dir.file("link.db");
        std::os::unix::fs::symlink("crew.db", &link).unwrap();
        std::fs::write(dir.file(old), "old").unwrap();
        let url = format!("turso://{link}{option}");
        let error = fails(&["restore", &file, &url]);
        assert!(error.contains(&dir.file(old)), "{error}");
        let mut before = [old, "link.db"];
        before.sort_unstable();
        assert_eq!(dir.names(), before);
        std::fs::remove_file(dir.file(old)).unwrap();
        succeeds(&["restore", &file, &url]);
    }
}

/// The server that made the file may have given out numbers by a clock that is ahead.
#[test]
fn a_restore_counts_from_the_later_of_two_clocks() {
    let files = Dir::new("clocks");
    let mut board = Snapshot::default();
    board.tasks.push(Task::new("t", "work"));
    let before = now();
    for (taken_at, earliest, latest) in [
        (before + 100_000, before + 100_000, before + 100_000),
        (before - 100_000, before, before + 600),
    ] {
        let file = files.file("board");
        write_taken_at(&file, &board, taken_at);
        for db in Database::all() {
            succeeds(&["restore", &file, &db.url]);
            let version = db.board().tasks[0].version;
            assert!(
                (earliest * 1000..=latest * 1000).contains(&version),
                "{}: {version} for {taken_at}",
                db.kind
            );
        }
    }
}

/// Until this clock is past the times in the file, each restore of it gives the same
/// numbers. A version is such a time too, after a restore.
#[test]
fn a_restore_warns_when_this_clock_is_behind_the_backup() {
    let files = Dir::new("behind");
    let file = files.file("board");
    let later = now() + 100_000;
    for (taken_at, state, version, warns) in [
        (later, "open", 0, true),
        (now(), "open", 0, false),
        (5, "claimed", later * 1000, true),
        (5, "open", now() * 1000, false),
        (5, "done", later * 1000, false),
        (5, "failed", later * 1000, true),
    ] {
        let mut board = large_board(1);
        board.tasks[0].state = state.into();
        board.tasks[0].version = version;
        write_taken_at(&file, &board, taken_at);
        for db in Database::all() {
            let out = harbormaster(&["restore", &file, &db.url]);
            assert!(out.status.success(), "{}: {}", db.kind, said(&out));
            let said = said(&out);
            assert_eq!(said.contains("the same versions"), warns, "{said}");
            assert_eq!(said.is_empty(), !warns, "{said}");
        }
    }
}

#[test]
fn a_backup_says_when_it_was_taken() {
    let dir = Dir::new("when");
    let server = Server::start("turso://:memory:");
    let before = now();
    succeeds(&["backup", &server.addr, &dir.file("board")]);
    let taken_at = read_backup(&dir.file("board")).taken_at;
    assert!((before..=now()).contains(&taken_at), "{taken_at}");
}

/// A file name on Linux need not be UTF-8 (macOS refuses such a name). Both commands take
/// paths, so neither may panic while reading the arguments.
#[cfg(target_os = "linux")]
#[test]
fn backup_and_restore_take_a_path_that_is_not_utf8() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = Dir::new("not-utf8");
    let file = dir.0.join(OsString::from_vec(b"board-\xff".to_vec()));
    let server = Server::start("turso://:memory:");
    let mut c = Conn::open(&server.addr);
    c.ask(&json!({"op":"insert_task","id":"t","title":"work"}));

    let out = Command::new(PROGRAM)
        .arg("backup")
        .arg(&server.addr)
        .arg(&file)
        .output()
        .unwrap();
    assert!(out.status.success(), "backup: {}", said(&out));
    let backup = backup::read(BufReader::new(std::fs::File::open(&file).unwrap())).unwrap();
    assert_eq!(backup.snapshot.tasks.len(), 1);

    let db = Database::new("turso").unwrap();
    let out = Command::new(PROGRAM)
        .arg("restore")
        .arg(&file)
        .arg(&db.url)
        .output()
        .unwrap();
    assert!(out.status.success(), "restore: {}", said(&out));
    assert_eq!(db.board().tasks.len(), 1);
}

/// What a restore into a new Turso file leaves when it is killed. With `?mvcc` that can
/// include the files in which the database is made (ADR 0084).
fn leave_unfinished(dir: &Dir) {
    std::fs::create_dir(dir.file("crew.db.restoring")).unwrap();
    for name in [
        "lock",
        "board.db",
        "board.db-wal",
        "board.db-log",
        "board.db.unfinished.lock",
        "board.db.unfinished.db",
        "board.db.unfinished.db-wal",
        "board.db.unfinished.db-log",
    ] {
        std::fs::write(dir.file(&format!("crew.db.restoring/{name}")), "half").unwrap();
    }
}

#[test]
fn what_a_killed_restore_left_is_cleared_by_the_next() {
    let files = Dir::new("files");
    let file = files.file("board");
    write(&file, &large_board(3));
    for db in Database::all().filter(|db| db.file().is_some()) {
        leave_unfinished(&db.dir);
        succeeds(&["restore", &file, &db.url]);
        let left = db.dir.names();
        assert!(!left.contains(&"crew.db.restoring".into()), "{left:?}");
        assert_eq!(without_versions(db.board()), large_board(3), "{}", db.kind);

        // The kill can also come when the board has its name already.
        leave_unfinished(&db.dir);
        let error = fails(&["restore", &file, &db.url]);
        assert!(error.contains("3 tasks and 3 notes"), "{error}");
        let left = db.dir.names();
        assert!(!left.contains(&"crew.db.restoring".into()), "{left:?}");
    }
}

fn start_restore(file: &str, url: &str) -> Child {
    Command::new(PROGRAM)
        .args(["restore", file, url])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn wait_for(path: &str) {
    let start = Instant::now();
    while !Path::new(path).exists() {
        assert!(start.elapsed() < Duration::from_secs(60), "no {path}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_database_that_comes_while_the_restore_runs_is_not_overwritten() {
    let files = Dir::new("files");
    let file = files.file("board");
    write(&file, &large_board(1500));
    for kind in ["turso", "mvcc"] {
        let db = Database::new(kind).unwrap();
        let child = start_restore(&file, &db.url);
        wait_for(&db.dir.file("crew.db.restoring"));
        std::fs::write(db.dir.file("crew.db"), "mine").unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{kind}: {}", said(&out));
        assert!(said(&out).contains("already exists"), "{}", said(&out));
        assert_eq!(db.dir.names(), ["crew.db"], "{kind}");
        assert_eq!(std::fs::read(db.dir.file("crew.db")).unwrap(), b"mine");
    }
}

#[test]
fn a_restore_beside_a_running_one_is_refused() {
    let files = Dir::new("files");
    let file = files.file("board");
    write(&file, &large_board(1));
    let db = Database::new("turso").unwrap();
    leave_unfinished(&db.dir);
    let part = |name| std::fs::read_to_string(db.dir.file(&format!("crew.db.restoring/{name}")));
    let lock = std::fs::File::open(db.dir.file("crew.db.restoring/lock")).unwrap();
    lock.lock().unwrap();
    let error = fails(&["restore", &file, &db.url]);
    assert!(error.contains("another restore"), "{error}");
    for name in ["board.db", "board.db-wal", "board.db-log"] {
        assert_eq!(part(name).unwrap(), "half", "{name}");
    }
    drop(lock);
    succeeds(&["restore", &file, &db.url]);
}

/// Turso would make a database of it in place, where a kill can leave half of one.
#[test]
fn an_empty_file_is_not_taken_for_a_database() {
    let files = Dir::new("files");
    let file = files.file("board");
    write(&file, &large_board(1));
    for kind in ["turso", "mvcc"] {
        let db = Database::new(kind).unwrap();
        std::fs::write(db.file().unwrap(), "").unwrap();
        let error = fails(&["restore", &file, &db.url]);
        assert!(error.contains("is an empty file"), "{kind}: {error}");
        assert_eq!(db.dir.names(), ["crew.db"], "{kind}");
        std::fs::remove_file(db.file().unwrap()).unwrap();
        succeeds(&["restore", &file, &db.url]);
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
fn a_restore_into_an_existing_database_leaves_no_wal() {
    let dir = Dir::new("wal");
    let file = dir.file("board");
    let board = large_board(3);
    write(&file, &board);
    let database = Database::new("turso").unwrap();
    let path = database.file().unwrap();
    run(async {
        let db = connect(&database.url).await.unwrap();
        db.migrate().await.unwrap();
    });
    let wal = format!("{}-wal", path.display());
    let wal_size = || std::fs::metadata(&wal).map_or(0, |m| m.len());
    assert!(wal_size() > 0, "the WAL should have grown");
    succeeds(&["restore", &file, &database.url]);
    assert_eq!(wal_size(), 0);
    assert_eq!(without_versions(database.board()), board);
}

#[test]
fn a_restore_into_memory_creates_no_file() {
    let dir = Dir::new("memory-file");
    let file = dir.file("board");
    write(&file, &large_board(1));
    let out = Command::new(PROGRAM)
        .current_dir(&dir.0)
        .args(["restore", &file, "turso://:memory:"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", said(&out));
    assert_eq!(dir.names(), ["board"]);
}

#[test]
fn backup_and_restore_say_how_many_repo_limits_they_wrote() {
    let dir = Dir::new("counted");
    for (limits, says) in [
        (0, "3 tasks and 3 notes"),
        (1, "3 tasks and 3 notes, and 1 repo limit"),
        (2, "3 tasks and 3 notes, and 2 repo limits"),
    ] {
        let mut board = large_board(3);
        let repos = ["api", "web"].into_iter().take(limits);
        board.repo_limits = repos.map(|repo| RepoLimit::new(repo, 1)).collect();
        let start = dir.file(&format!("start{limits}"));
        write(&start, &board);
        let db = Database::new("turso").unwrap();
        let (told, _) = tells(&["restore", &start, &db.url]);
        assert_eq!(told, format!("restored {says}\n"));

        let server = Server::start(&db.url);
        let file = dir.file(&format!("board{limits}"));
        let (told, _) = tells(&["backup", &server.addr, &file]);
        assert_eq!(told, format!("backed up {says} to {file}\n"));
    }
}

#[test]
fn backup_and_restore_say_how_many_failures_events_and_lessons_they_wrote() {
    let dir = Dir::new("counted_failures");
    for (count, says) in [
        (1, "1 failure, and 1 failure event, and 1 lesson"),
        (2, "2 failures, and 2 failure events, and 2 lessons"),
    ] {
        let mut board = large_board(3);
        for i in 0..count {
            let id = format!("f{i}");
            board
                .failures
                .push(Failure::new(&id, "t", 1, "test", "ann", 1, "broke"));
            board
                .failure_events
                .push(FailureEvent::new(&id, &id, 2, "rerun", "ann", "ok"));
            board
                .lessons
                .push(Lesson::new(&id, &id, "web", vec![], "run it twice"));
        }
        let says = format!("3 tasks and 3 notes, and {says}");
        let start = dir.file(&format!("start{count}"));
        write(&start, &board);
        let db = Database::new("turso").unwrap();
        let (told, _) = tells(&["restore", &start, &db.url]);
        assert_eq!(told, format!("restored {says}\n"));

        let server = Server::start(&db.url);
        let file = dir.file(&format!("board{count}"));
        let (told, _) = tells(&["backup", &server.addr, &file]);
        assert_eq!(told, format!("backed up {says} to {file}\n"));
    }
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
        &["set-repo-limit"],
        &["set-repo-limit", "127.0.0.1:1", "web"],
        &["set-repo-limit", "127.0.0.1:1", "web", "1", "more"],
        &["list-repos"],
        &["list-repos", "127.0.0.1:1", "more"],
        &["approve-lesson"],
        &["approve-lesson", "127.0.0.1:1"],
        &["approve-lesson", "127.0.0.1:1", "l1", "more"],
        &["import-plan"],
        &["import-plan", "127.0.0.1:1", "more"],
        &["import"],
        &["import", "127.0.0.1:1", "more"],
        &["reject-result"],
        &["reject-result", "127.0.0.1:1", "t1"],
        &["reject-result", "127.0.0.1:1", "t1", "bad", "more"],
        &["reject", "127.0.0.1:1", "t1", "bad"],
        &["turso://:memory:"],
        &["turso://:memory:", "not-an-address", "more"],
    ] {
        let out = harbormaster(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", said(&out));
        for line in [
            "harbormaster backup <",
            "harbormaster restore <",
            "harbormaster set-repo-limit <127.0.0.1:port> <repo> <number|none>\n",
            "harbormaster list-repos <127.0.0.1:port>\n",
            "harbormaster approve-lesson <127.0.0.1:port> <lesson-id>\n",
            "harbormaster import-plan <127.0.0.1:port>\n",
            "harbormaster reject-result <127.0.0.1:port> <task> <summary>\n",
        ] {
            assert!(said(&out).contains(line), "{}", said(&out));
        }
    }
    assert!(dir.names().is_empty());
}

#[cfg(unix)]
#[test]
fn a_wrong_command_line_exits_2_when_nobody_reads_the_error() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    let (log, reader) = UnixStream::pair().unwrap();
    drop(reader);
    let status = Command::new(PROGRAM)
        .stderr(Stdio::from(OwnedFd::from(log)))
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2), "{status}");
}

#[cfg(unix)]
#[test]
fn a_non_utf8_command_line_is_refused_with_usage() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    for args in [
        vec![OsStr::from_bytes(b"\xff")],
        vec![
            OsStr::from_bytes(b"turso://:memory:"),
            OsStr::from_bytes(b"127.0.0.1:\xff"),
        ],
        vec![OsStr::from_bytes(b"\xff"), OsStr::new("127.0.0.1:0")],
        vec![
            OsStr::new("set-repo-limit"),
            OsStr::new("127.0.0.1:1"),
            OsStr::new("web"),
            OsStr::from_bytes(b"\xff"),
        ],
        vec![
            OsStr::new("set-repo-limit"),
            OsStr::new("127.0.0.1:1"),
            OsStr::from_bytes(b"we\xff"),
            OsStr::new("1"),
        ],
        vec![
            OsStr::new("set-repo-limit"),
            OsStr::from_bytes(b"127.0.0.1:\xff"),
            OsStr::new("web"),
            OsStr::new("1"),
        ],
        vec![
            OsStr::new("list-repos"),
            OsStr::from_bytes(b"127.0.0.1:\xff"),
        ],
        vec![
            OsStr::new("backup"),
            OsStr::from_bytes(b"127.0.0.1:\xff"),
            OsStr::new("never-written"),
        ],
        vec![
            OsStr::new("reject-result"),
            OsStr::new("127.0.0.1:1"),
            OsStr::new("t1"),
            OsStr::from_bytes(b"bad\xff"),
        ],
    ] {
        let out = Command::new(PROGRAM)
            .args(args.iter().copied())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", said(&out));
        assert!(
            said(&out).contains("usage: harbormaster "),
            "{args:?}: {}",
            said(&out)
        );
    }
}

/// Wherever the kill comes, the database is empty or has the whole board, and an empty
/// one takes the restore again. A new Turso file is there only once it is whole.
///
/// Half of the kills come in the first moments, when Turso makes its files. A third of the
/// rounds restore into a database whose tables exist.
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
        let started = Instant::now();
        succeeds(&["restore", &file, &timed.url]);
        let whole = started.elapsed();
        drop(timed);
        let mut empty = 0;
        for round in 0..rounds() {
            let db = Database::new(kind).unwrap();
            let used_before = round % 3 == 2;
            if used_before {
                db.board();
            }
            let mut child = start_restore(&file, &db.url);
            let after = some_time(if round % 2 == 0 {
                whole.min(Duration::from_millis(100))
            } else {
                whole
            });
            std::thread::sleep(after);
            let _ = child.kill();
            let killed = !child.wait().unwrap().success();
            let there = db.file().is_some_and(|f| f.exists());
            let left = harbormaster(&["restore", &file, &db.url]);
            if left.status.success() {
                empty += 1;
                assert!(
                    killed,
                    "{kind}: a restore that said it was done left nothing"
                );
                assert!(
                    used_before || !there,
                    "{kind}, killed after {after:?}: a part under the final name"
                );
            } else {
                let error = said(&left);
                assert!(
                    error.contains("it has 1500 tasks and 1500 notes"),
                    "{kind}, round {round}, killed after {after:?}: {error}"
                );
            }
            let names = db.dir.names();
            assert!(!names.contains(&"crew.db.restoring".into()), "{names:?}");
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
        let started = Instant::now();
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

/// Clients that ask for a backup and then read nothing hold up nobody: when the first bytes
/// are out, the server has let go of the connection or the thread that read the board. There
/// are more of them than the store has of either.
#[test]
fn clients_that_do_not_read_their_backup_hold_up_nobody() {
    let clients = 8 + std::thread::available_parallelism().unwrap().get();
    for db in Database::all() {
        let temp = Dir::new("temp");
        let files = Dir::new("files");
        let file = files.file("board");
        // Much more than the system keeps on its way to a client.
        write(&file, &large_board(8_000));
        succeeds(&["restore", &file, &db.url]);
        let server = Server::start_with_temp(&db.url, &temp.0);
        let mut stalled = Vec::new();
        // One after the other, so that how long a backup takes decides nothing: only one is
        // read at a time, and all before it are stalled.
        for i in 0..clients {
            let mut c = Conn::open(&server.addr);
            c.0.get_mut().write_all(b"{\"op\":\"backup\"}\n").unwrap();
            let header = br#"{"backup""#;
            let mut start = [0; 9];
            let since = Instant::now();
            loop {
                let n = c.0.get_ref().peek(&mut start).unwrap();
                assert!(
                    n > 0 && header.starts_with(&start[..n]),
                    "{}, client {i}: {:?}",
                    db.kind,
                    String::from_utf8_lossy(&start[..n])
                );
                if n == start.len() {
                    break;
                }
                // `peek` gives the same bytes again at once, so the read timeout does not apply.
                assert!(
                    since.elapsed() < Duration::from_secs(60),
                    "{}, client {i}: only {n} bytes",
                    db.kind
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            stalled.push(c);
        }
        let mut c = Conn::open(&server.addr);
        let found = c.ask(&json!({"op":"search_notes","keyword":"nowhere"}));
        assert_eq!(found, json!({"notes":[]}), "{}", db.kind);
        let task = c.ask(&json!({"op":"get_task","id":"t000001"}));
        assert_eq!(task["task"]["id"], "t000001", "{}: {task}", db.kind);
        // The files have no name, so nothing is left of them, whatever happens to the server.
        #[cfg(unix)]
        assert!(temp.names().is_empty(), "{}: {:?}", db.kind, temp.names());

        let whole = stalled.pop().unwrap();
        whole
            .0
            .get_ref()
            .shutdown(std::net::Shutdown::Write)
            .unwrap();
        let read = backup::read(whole.0).unwrap().snapshot;
        assert_eq!(without_versions(read), large_board(8_000), "{}", db.kind);
        drop(stalled);
        let count = c.ask(&json!({"op":"count_notes"}));
        assert_eq!(count, json!({"count":8000}), "{}", db.kind);
    }
}

/// Backups that run at the same time do not wait for one another. There are more of them
/// than the store has connections or threads, of a board small enough that speed decides
/// nothing.
#[test]
fn backups_asked_for_at_once_all_come_whole() {
    let clients = 8 + std::thread::available_parallelism().unwrap().get();
    for db in Database::all() {
        let files = Dir::new("files");
        let file = files.file("board");
        write(&file, &large_board(200));
        succeeds(&["restore", &file, &db.url]);
        let server = Server::start(&db.url);
        let mut open: Vec<Conn> = (0..clients).map(|_| Conn::open(&server.addr)).collect();
        for c in &mut open {
            c.0.get_mut().write_all(b"{\"op\":\"backup\"}\n").unwrap();
            c.0.get_ref().shutdown(std::net::Shutdown::Write).unwrap();
        }
        for (i, c) in open.into_iter().enumerate() {
            let read = backup::read(c.0).map(|b| without_versions(b.snapshot));
            let read = read.unwrap_or_else(|e| panic!("{}, client {i}: {e}", db.kind));
            assert_eq!(read, large_board(200), "{}", db.kind);
        }
    }
}

/// The error comes in place of the file, not after a part of it.
#[test]
fn a_backup_that_the_server_cannot_finish_says_why() {
    let Some(db) = Database::new("postgres") else {
        return;
    };
    let files = Dir::new("files");
    let file = files.file("board");
    write(&file, &large_board(50));
    succeeds(&["restore", &file, &db.url]);
    let schema = db.schema.as_ref().unwrap();
    // The lessons are the last rows of a backup.
    psql(
        &std::env::var("HARBORMASTER_TEST_PG_URL").unwrap(),
        &format!(
            "INSERT INTO {schema}.lessons (id, failure, repo, paths, text, state, times_shown,
             times_failed_after) VALUES ('l', 'f', 'r', 'no list', 't', 'active', 0, 0)"
        ),
    );
    let server = Server::start(&db.url);
    let error = fails(&["backup", &server.addr, &files.file("new")]);
    assert!(
        error.contains("the server refused: storage error"),
        "{error}"
    );
    assert_eq!(files.names(), ["board"]);
    let count = Conn::open(&server.addr).ask(&json!({"op":"count_notes"}));
    assert_eq!(count, json!({"count":50}));
}

#[test]
fn a_server_that_has_no_place_for_the_backup_says_so_and_works_on() {
    let files = Dir::new("files");
    let gone = files.0.join("gone");
    let server = Server::start_with_temp("turso://:memory:", &gone);
    let error = fails(&["backup", &server.addr, &files.file("new")]);
    assert!(error.contains("cannot write the backup in"), "{error}");
    assert!(error.contains(gone.to_str().unwrap()), "{error}");
    assert!(files.names().is_empty(), "{:?}", files.names());
    std::fs::create_dir(&gone).unwrap();
    succeeds(&["backup", &server.addr, &files.file("new")]);
}

/// A backup that comes through a pipe can be read only once.
#[cfg(unix)]
#[test]
fn a_backup_is_restored_from_a_pipe() {
    let files = Dir::new("files");
    let file = files.file("board");
    let board = large_board(300);
    write(&file, &board);
    for db in Database::all() {
        let out = Command::new("sh")
            .args(["-c", "cat \"$1\" | \"$0\" restore /dev/stdin \"$2\""])
            .args([PROGRAM, &file, &db.url])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}: {}", db.kind, said(&out));
        assert_eq!(without_versions(db.board()), board, "{}", db.kind);
    }
}

/// No program writes such a file, but nothing says that one is wrong.
#[test]
fn a_file_whose_rows_are_in_another_order_still_restores() {
    let files = Dir::new("files");
    let file = files.file("board");
    let mut board = large_board(20);
    board.tasks[3].state = "done".into();
    board.links = vec![
        crewlog::Link::new("t000007", "t000001"),
        crewlog::Link::new("t000007", "t000002"),
    ];
    board.repo_limits = vec![RepoLimit::new("app", 1), RepoLimit::new("web", 2)];
    let text: String = backup::lines(&board, 5).map(Result::unwrap).collect();
    let mut lines: Vec<_> = text.lines().collect();
    let last = lines.len() - 1;
    lines[1..last].reverse();
    let swapped = lines.join("\n") + "\n";
    let swapped = swapped.replace("[\"t000001\",\"t000002\"]", "[\"t000002\",\"t000001\"]");
    // FNV-1a, as ADR 0063 gives it, over all but the last line.
    let end = swapped.trim_end().rfind('\n').unwrap() + 1;
    let sum = swapped.as_bytes()[..end]
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |sum, byte| {
            (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let old_sum = text.rsplit('"').nth(1).unwrap();
    std::fs::write(&file, swapped.replace(old_sum, &format!("{sum:016x}"))).unwrap();
    for db in Database::all() {
        succeeds(&["restore", &file, &db.url]);
        assert_eq!(without_versions(db.board()), board, "{}", db.kind);
    }
}

/// Through the real server on every database; `server.rs` sends these requests on Turso only.
#[test]
fn a_note_put_on_a_task_is_still_on_it_after_a_restore() {
    let files = Dir::new("files");
    let put = |id: &str, task: &str| {
        json!({"op":"insert_note_on_task","id":id,"ts":7,"author":"pc/lead","kind":"decision",
            "body":"Leave the old table alone.","task":task})
    };
    let list = json!({"op":"list_notes","task":"t1"});
    for from in Database::all() {
        let server = Server::start(&from.url);
        let mut c = Conn::open(&server.addr);
        for (note, task) in [("n1", "t1"), ("n2", "t2")] {
            c.ask(&json!({"op":"insert_task","id":task,"title":"work"}));
            assert_eq!(c.ask(&put(note, task)), json!({"ok":true}));
        }
        let notes = c.ask(&list);
        assert_eq!(notes["notes"].as_array().unwrap().len(), 1, "{notes}");
        assert_eq!(notes["notes"][0]["id"], "n1");
        assert_eq!(notes["notes"][0]["task"], "t1");
        let file = files.file(from.kind);
        succeeds(&["backup", &server.addr, &file]);
        drop(server);

        for to in Database::all() {
            succeeds(&["restore", &file, &to.url]);
            let server = Server::start(&to.url);
            let mut c = Conn::open(&server.addr);
            assert_eq!(c.ask(&list), notes, "{} to {}", from.kind, to.kind);
            assert_eq!(c.ask(&put("n1", "t1")), json!({"ok":true}));
            assert_eq!(c.ask(&put("n3", "t9"))["code"], "no_such_task");
            assert_eq!(c.ask(&list), notes, "{}", to.kind);
        }
    }
}

/// Runs the command, which must exit 0, and returns what it wrote to stdout and to stderr.
fn tells(args: &[&str]) -> (String, String) {
    let out = harbormaster(args);
    assert!(out.status.success(), "{args:?}: {}", said(&out));
    (String::from_utf8(out.stdout.clone()).unwrap(), said(&out))
}

fn create_in(c: &mut Conn, repo: &str, ids: &[&str]) {
    for id in ids {
        let task = json!({"op":"create_task","id":id,"title":"x","created_by":"lead","repo":repo});
        assert_eq!(c.ask(&task)["created"], true);
    }
}

#[test]
fn a_limit_from_the_command_line_counts_from_the_next_claim_on() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        let mut c = Conn::open(&server.addr);
        create_in(&mut c, "web", &["t1", "t2", "t3"]);
        create_in(&mut c, "org/api", &["t4"]);
        let list = |addr: &str| {
            let (told, warned) = tells(&["list-repos", addr]);
            assert_eq!(warned, "");
            told
        };
        let set = |addr: &str, limit: &str| {
            let (told, warned) = tells(&["set-repo-limit", addr, "web", limit]);
            assert_eq!(warned, "", "web has tasks");
            told
        };
        let mut claim = |id: &str, ttl: i64| {
            c.ask(&json!({"op":"claim_task","id":id,"owner":"ann","expected_version":0,"ttl":ttl}))
        };

        assert_eq!(set(&server.addr, "2"), "web has a limit of 2\n");
        let ends = claim("t1", 600)["lease_until"].clone();
        assert_eq!(claim("t2", 900)["claimed"], true);
        let full = format!("web is full: 2 claimed, the limit is 2; the next lease ends at {ends}");
        assert_eq!(claim("t3", 60), json!({"error":full,"code":"repo_full"}));
        assert_eq!(
            list(&server.addr),
            "org/api limit none claimed 0\nweb limit 2 claimed 2\n"
        );

        assert_eq!(set(&server.addr, "0"), "web is paused: its limit is 0\n");
        assert_eq!(claim("t3", 60)["error"], "web is paused: its limit is 0");
        assert_eq!(claim("t4", 60)["claimed"], true, "another repo");
        drop(server);
        let server = Server::start(&db.url);
        assert_eq!(
            list(&server.addr),
            "org/api limit none claimed 1\nweb limit 0 claimed 2\n",
            "{}: after kill -9",
            db.kind
        );
        assert_eq!(set(&server.addr, "none"), "web has no limit\n");
        let claimed = Conn::open(&server.addr)
            .ask(&json!({"op":"claim_task","id":"t3","owner":"ann","expected_version":0,"ttl":60}));
        assert_eq!(claimed["claimed"], true, "{}", db.kind);
    }
}

#[test]
fn an_empty_board_lists_nothing_and_takes_a_limit_for_a_repo_without_tasks() {
    let files = Dir::new("files");
    let file = files.file("board");
    write(&file, &large_board(1));
    for db in Database::all() {
        let server = Server::start(&db.url);
        let (told, warned) = tells(&["list-repos", &server.addr]);
        assert_eq!(told, "", "nothing for a script to read");
        assert_eq!(
            warned,
            "harbormaster: no repo has a limit or an unfinished task\n"
        );
        let set = tells(&["set-repo-limit", &server.addr, "web", "1"]);
        assert_eq!(set, ("web has a limit of 1\n".into(), String::new()));
        let (told, _) = tells(&["list-repos", &server.addr]);
        assert_eq!(told, "web limit 1 claimed 0\n");
        drop(server);

        let error = fails(&["restore", &file, &db.url]);
        assert!(error.contains("not empty"), "{}: {error}", db.kind);
        assert!(error.contains("1 repo limit"), "{}: {error}", db.kind);
    }
}

#[test]
fn a_name_that_is_new_beside_others_gets_a_hint_with_theirs() {
    let server = Server::start("turso://:memory:");
    let mut c = Conn::open(&server.addr);
    create_in(&mut c, "web", &["t1"]);
    create_in(&mut c, "org/api", &["t2"]);
    let set = |repo: &str, limit: &str| tells(&["set-repo-limit", &server.addr, repo, limit]);
    let hint = |repo: &str, others: &str| {
        format!(
            "harbormaster: is {repo} spelled right? It had no limit and has no unfinished task. \
             The repos that have either: {others}\n"
        )
    };

    let (told, warned) = set("Web", "0");
    assert_eq!(
        told, "Web is paused: its limit is 0\n",
        "it is set all the same"
    );
    assert_eq!(warned, hint("Web", "org/api, web"));
    assert_eq!(
        set("Web", "none"),
        ("Web has no limit\n".into(), String::new())
    );
    let (told, warned) = set("Web", "none");
    assert_eq!(told, "Web has no limit\n");
    assert_eq!(warned, hint("Web", "org/api, web"), "it lifted no limit");
    let (_, warned) = set("web\u{200b}", "none");
    assert_eq!(warned, hint("\"web\\u{200b}\"", "org/api, web"));

    let names: Vec<String> = (0..18).map(|i| format!("a{i:02}")).collect();
    for name in &names {
        create_in(&mut c, name, &[name]);
    }
    let all = format!("{}, org/api, web", names.join(", "));
    assert_eq!(set("wbe", "none").1, hint("wbe", &all), "20 are shown");
    create_in(&mut c, "a18", &["a18"]);
    let all = format!("{}, a18, org/api and 1 more", names.join(", "));
    assert_eq!(set("wbe", "none").1, hint("wbe", &all));
}

#[test]
fn a_limit_on_the_command_line_is_a_number_from_0_on_or_none() {
    let server = Server::start("turso://:memory:");
    let set = |limit: &str| harbormaster(&["set-repo-limit", &server.addr, "web", limit]);
    let list = || tells(&["list-repos", &server.addr]).0;
    for limit in ["0", "1", "9223372036854775807"] {
        assert!(set(limit).status.success(), "{limit}");
        assert_eq!(list(), format!("web limit {limit} claimed 0\n"));
    }
    let before = list();
    for limit in ["9223372036854775808", "-1", "1.5", "two", "None", "", " 1"] {
        let out = set(limit);
        assert_eq!(out.status.code(), Some(2), "{limit:?}: {}", said(&out));
        let says = format!(
            "harbormaster: a limit is `none` or a number from 0 to 9223372036854775807, not \
             {limit:?}\n"
        );
        assert!(said(&out).starts_with(&says), "{}", said(&out));
        assert_eq!(list(), before, "{limit:?}");
    }
}

#[test]
fn a_name_that_no_task_can_have_is_refused() {
    let server = Server::start("turso://:memory:");
    let longest = "r".repeat(200);
    tells(&["set-repo-limit", &server.addr, &longest, "1"]);
    let error = fails(&["set-repo-limit", &server.addr, &"r".repeat(201), "1"]);
    let says = "harbormaster: the server refused: `repo` must be 1 to 200 bytes, not 201\n";
    assert_eq!(error, says);
    let (told, _) = tells(&["list-repos", &server.addr]);
    assert_eq!(told, format!("{longest} limit 1 claimed 0\n"));
}

#[test]
fn a_person_can_reject_a_result_and_the_failure_names_the_claim_that_made_it() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        let mut c = Conn::open(&server.addr);
        create_in(&mut c, "web", &["t 1"]);
        // The first claim is given back, so the result is that of a later one.
        for (version, end) in [(0, "release_task"), (2, "finish_task")] {
            let claim =
                json!({"op":"claim_task","id":"t 1","owner":"ann","expected_version":version});
            assert_eq!(c.ask(&claim)["claimed"], true, "{}", db.kind);
            let mut end = json!({"op":end,"id":"t 1","owner":"ann","version":version + 1});
            if end["op"] == "finish_task" {
                end["outcome"] = "done".into();
            }
            assert!(c.ask(&end)["error"].is_null(), "{}", db.kind);
        }
        let before = c.ask(&json!({"op":"get_task","id":"t 1"}));
        assert_eq!(before["task"]["state"], "done", "{before}");

        let (told, warned) = tells(&["reject-result", &server.addr, "t 1", "it is wrong"]);
        assert_eq!(warned, "", "{}", db.kind);
        let id = told.strip_prefix("rejected \"t\\u{20}1\": failure ");
        let id = id.and_then(|id| id.strip_suffix('\n'));
        let id = id.unwrap_or_else(|| panic!("{}: {told:?}", db.kind));

        let mut failures = c.ask(&json!({"op":"list_failures"}))["failures"].take();
        assert!(failures[0]["ts"].take().is_i64());
        assert_eq!(
            failures,
            json!([{"id":id,"task":"t 1","claim_version":3,"kind":"rejected",
                "author":"person","ts":null,"start_commit":"","fingerprint":"",
                "summary":"it is wrong","files":[],"parent":null}]),
            "{}",
            db.kind
        );
        let after = c.ask(&json!({"op":"get_task","id":"t 1"}));
        assert_eq!(after, before, "{}: the task stays as it is", db.kind);

        for summary in ["", " ", "\u{1b}[2J"] {
            let error = fails(&["reject-result", &server.addr, "t 1", summary]);
            assert!(error.contains("`summary`"), "{summary:?}: {error}");
        }
        let failures = c.ask(&json!({"op":"list_failures"}));
        assert_eq!(failures["failures"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn rejecting_a_result_of_an_unknown_task_records_nothing() {
    let server = Server::start("turso://:memory:");
    let error = fails(&["reject-result", &server.addr, "missing\nid", "bad result"]);
    assert_eq!(error, "harbormaster: there is no task \"missing\\nid\"\n");
    let mut c = Conn::open(&server.addr);
    assert_eq!(c.ask(&json!({"op":"list_failures"}))["failures"], json!([]));
}

/// As `get_task` answers.
const TASK: &str = "{\"task\":{\"id\":\"t1\",\"version\":1}}\n";

#[test]
fn rejecting_a_result_on_a_server_too_old_says_to_upgrade_and_records_nothing() {
    const TOO_OLD: &str = "{\"error\":\"bad request: unknown variant `report_failure`, expected \
                           one of `insert_note`\"}\n";
    let addr = scripted_server(&[TASK, TOO_OLD]);
    let error = fails(&["reject-result", &addr, "t1", "bad result"]);
    assert_eq!(
        error,
        "harbormaster: the server is too old for this; upgrade it\n"
    );
}

#[test]
fn a_rejection_without_an_ok_reply_or_after_a_reset_says_it_may_be_recorded() {
    const NOT_OK: &str = "{\"ok\":false}\n";
    const WRONG_REPLY: &str = "{\"count\":1}\n";
    let may_be = "the failure may have been recorded; list_failures shows it";
    for replies in [&[TASK, NOT_OK], &[TASK, WRONG_REPLY]] {
        let addr = scripted_server(replies);
        let error = fails(&["reject-result", &addr, "t1", "bad result"]);
        assert!(error.contains(may_be), "{replies:?}: {error}");
    }
    let addr = resetting_server(&[TASK]);
    let error = fails(&["reject-result", &addr, "t1", "bad result"]);
    assert!(error.contains(may_be), "{error}");
    let error = fails(&["reject-result", &scripted_server(&[NOT_OK]), "t1", "x"]);
    assert!(error.contains("is not a harbormaster server"), "{error}");
}

/// A backup file that was changed by hand can hold a name that `create_task` refuses.
#[test]
fn an_odd_name_is_one_word_on_one_line_of_the_list() {
    let dir = Dir::new("odd");
    let mut board = Snapshot::default();
    let names = [
        ("", r#""""#),
        ("a b\nweb limit 9", r#""a\u{20}b\nweb\u{20}limit\u{20}9""#),
        ("a\"b", r#""a\"b""#),
        ("a\\b", r#""a\\b""#),
        ("a\u{200b}", r#""a\u{200b}""#),
        ("e\u{301}", r#""e\u{301}""#),
        ("it's", "it's"),
        ("web\u{2800}", r#""web\u{2800}""#),
        ("web\u{303f}", r#""web\u{303f}""#),
        ("web\u{3164}", r#""web\u{3164}""#),
        ("web\u{13441}", r#""web\u{13441}""#),
        ("web\u{13442}", r#""web\u{13442}""#),
        ("web\u{1d159}", r#""web\u{1d159}""#),
        ("web\u{1da7f}", r#""web\u{1da7f}""#),
        ("web\u{1da80}", r#""web\u{1da80}""#),
        ("\u{e9}", "\u{e9}"),
    ];
    for (name, _) in names {
        board.repo_limits.push(RepoLimit::new(name, 1));
    }
    write(&dir.file("board"), &board);
    let url = format!("turso://{}", dir.file("crew.db"));
    succeeds(&["restore", &dir.file("board"), &url]);
    let server = Server::start(&url);
    let (told, _) = tells(&["list-repos", &server.addr]);
    let lines = names.map(|(_, word)| format!("{word} limit 1 claimed 0"));
    assert_eq!(told.lines().collect::<Vec<_>>(), lines);
}

/// A blank glyph looks like no character at all, so a name with one must show the escape.
#[test]
fn a_blank_name_shows_the_escape_in_the_list_and_the_hint() {
    let dir = Dir::new("blank");
    let mut board = Snapshot::default();
    for name in ["web", "web\u{2800}", "web\u{303f}", "web\u{1d159}"] {
        board.repo_limits.push(RepoLimit::new(name, 1));
    }
    write(&dir.file("board"), &board);
    let url = format!("turso://{}", dir.file("crew.db"));
    succeeds(&["restore", &dir.file("board"), &url]);
    let server = Server::start(&url);
    let (told, _) = tells(&["list-repos", &server.addr]);
    assert_eq!(
        told.lines().collect::<Vec<_>>(),
        [
            "web limit 1 claimed 0",
            r#""web\u{2800}" limit 1 claimed 0"#,
            r#""web\u{303f}" limit 1 claimed 0"#,
            r#""web\u{1d159}" limit 1 claimed 0"#,
        ]
    );
    let (_, warned) = tells(&["set-repo-limit", &server.addr, "wbe", "none"]);
    assert_eq!(
        warned,
        concat!(
            "harbormaster: is wbe spelled right? It had no limit and has no unfinished task. ",
            "The repos that have either: web, \"web\\u{2800}\", \"web\\u{303f}\", ",
            "\"web\\u{1d159}\"\n"
        )
    );
}

/// Answers each line of one connection with the next of `replies`, then closes it.
fn scripted_server<R: AsRef<[u8]> + Sync>(replies: &'static [R]) -> String {
    server_that_ends_with(replies, |_| ())
}

/// Leaves the request after `replies` unread and closes, which resets the connection.
fn resetting_server(replies: &'static [&'static str]) -> String {
    server_that_ends_with(replies, |socket| {
        socket.peek(&mut [0]).unwrap();
    })
}

fn server_that_ends_with<R: AsRef<[u8]> + Sync>(
    replies: &'static [R],
    end: fn(&TcpStream),
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        let mut requests = BufReader::new(socket.try_clone().unwrap()).lines();
        for reply in replies {
            requests.next().unwrap().unwrap();
            (&socket).write_all(reply.as_ref()).unwrap();
        }
        end(&socket);
    });
    addr
}

#[test]
fn a_server_that_does_not_answer_as_it_should_is_an_error() {
    const TOO_OLD: &str = "{\"error\":\"bad request: unknown variant `list_repos`, expected one \
                           of `insert_note`\"}\n";
    for (replies, says) in [
        (&[TOO_OLD][..], "the server is too old for this; upgrade it"),
        (
            &["{\"error\":\"storage error: no disk\"}\n"],
            "the server refused: storage error: no disk",
        ),
        (
            &["HTTP/1.1 400 Bad Request\r\n"],
            "is not a harbormaster server",
        ),
        (&["{\"count\":1}\n"], "is not a harbormaster server"),
        (&["{\"repos\":"], "closed the connection without an answer"),
    ] {
        for args in [&["list-repos"][..], &["set-repo-limit", "web", "1"]] {
            let addr = scripted_server(replies);
            let mut args = args.to_vec();
            args.insert(1, &addr);
            let error = fails(&args);
            assert!(error.contains(says), "{args:?}: {error}");
            assert!(!error.contains("may be set"), "nothing was sent: {error}");
        }
    }
    let lost = scripted_server(&["{\"repos\":[]}\n", ""]);
    let error = fails(&["set-repo-limit", &lost, "web", "1"]);
    assert!(
        error.contains("the limit may be set all the same; list-repos shows it"),
        "{error}"
    );

    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let closed = closed.unwrap().to_string();
    for args in [
        &["list-repos", &closed][..],
        &["set-repo-limit", &closed, "web", "1"],
    ] {
        let error = fails(args);
        assert!(error.contains(&format!("cannot reach {closed}")), "{error}");
    }
}

/// `backup` says the same for the first.
#[test]
fn a_connection_that_is_reset_and_a_reply_that_is_no_text_are_said_as_such() {
    let reset = "harbormaster: the connection to the server broke: ";
    for args in [&["list-repos"][..], &["set-repo-limit", "web", "1"]] {
        let with = |addr: &str| {
            let mut args = args.to_vec();
            args.insert(1, addr);
            fails(&args)
        };
        let error = with(&resetting_server(&[]));
        assert!(error.starts_with(reset), "{args:?}: {error}");
        assert!(!error.contains("may be set"), "nothing was sent: {error}");
        let addr = scripted_server(&[b"\xff\xfe\n"]);
        let another = format!("harbormaster: {addr} is not a harbormaster server\n");
        assert_eq!(with(&addr), another, "{args:?}");
    }
    let addr = resetting_server(&["{\"repos\":[]}\n"]);
    let error = fails(&["set-repo-limit", &addr, "web", "1"]);
    assert!(error.starts_with(reset), "{error}");
    assert!(error.contains("; the limit may be set"), "{error}");
}

/// A reset can also meet `backup` before its request has left, not only while it reads. The
/// server cannot choose which, so this is a best effort and the command runs many times.
#[cfg(unix)]
#[test]
fn a_connection_that_is_reset_before_the_backup_request_leaves_is_said_as_such() {
    let dir = Dir::new("reset-before");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let attempts = 60;
    let server = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        for _ in 0..attempts {
            let (socket, _) = listener.accept().unwrap();
            socket.set_nonblocking(true).unwrap();
            let socket = tokio::net::TcpStream::from_std(socket).unwrap();
            socket.set_zero_linger().unwrap();
        }
    });
    let reset = "harbormaster: the connection to the server broke: ";
    for i in 0..attempts {
        let file = dir.file(&format!("board{i}"));
        let error = fails(&["backup", &addr, &file]);
        assert!(
            error.starts_with(reset) || error.contains(&format!("cannot reach {addr}")),
            "{error}"
        );
    }
    server.join().unwrap();
    assert!(dir.names().is_empty(), "{:?}", dir.names());
}

/// Whatever else comes back, the command does not say that the limit is set.
#[test]
fn a_limit_is_set_only_if_the_server_says_ok() {
    const LIST: &str = "{\"repos\":[]}\n";
    let set = |addr: &str| harbormaster(&["set-repo-limit", addr, "web", "1"]);
    for replies in [
        &[LIST, "{\"ok\":false}\n"],
        &[LIST, "{\"ok\":\"true\"}\n"],
        &[LIST, "{\"repos\":[]}\n"],
        &[LIST, "{}\n"],
        &[LIST, "[true]\n"],
        &[LIST, "true\n"],
    ] {
        let out = set(&scripted_server(replies));
        assert_eq!(out.status.code(), Some(1), "{replies:?}: {}", said(&out));
        assert!(out.stdout.is_empty(), "{replies:?}");
        let says = "harbormaster: the server did not say ok; the limit may be set all the same; \
                    list-repos shows it\n";
        assert_eq!(said(&out), says, "{replies:?}");
    }
    let refused = scripted_server(&[LIST, "{\"error\":\"no disk\"}\n"]);
    let error = said(&set(&refused));
    assert_eq!(error, "harbormaster: the server refused: no disk\n");
    let newer = scripted_server(&[LIST, "{\"later\":1,\"ok\":true}\n"]);
    let out = set(&newer);
    assert!(out.status.success(), "{}", said(&out));
}

/// A script must not take a list that was cut off for a whole one.
#[cfg(target_os = "linux")]
#[test]
fn a_list_that_cannot_be_written_is_an_error() {
    let server = Server::start("turso://:memory:");
    tells(&["set-repo-limit", &server.addr, "web", "1"]);
    let list = |out: Stdio| {
        let mut list = Command::new(PROGRAM);
        list.args(["list-repos", &server.addr]).stdout(out);
        list.stderr(Stdio::piped()).spawn().unwrap()
    };
    let full = std::fs::File::options().write(true).open("/dev/full");
    let out = list(full.unwrap().into()).wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        said(&out).contains("cannot write the list"),
        "{}",
        said(&out)
    );

    let mut unread = list(Stdio::piped());
    drop(unread.stdout.take());
    let out = unread.wait_with_output().unwrap();
    assert!(out.status.success(), "as with `| head`: {}", said(&out));
}

fn import_plan(addr: &str, plan: &str) -> Output {
    let mut child = Command::new(PROGRAM)
        .args(["import-plan", addr])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(plan.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn imports_a_plan_twice_and_only_ready_tasks_can_be_claimed() {
    for db in Database::all() {
        imports_twice(&db);
    }
}

fn imports_twice(db: &Database) {
    let server = Server::start(&db.url);
    let plan = "\
- [ ] **A-1. First.** Do A.
- [ ] **B-1. Second.** Do B.
  _Depends on: A-1._
- [x] **C-1. Done.** Already done.
- [ ] **D-1. Fourth.** Do D.
  _Depends on: C-1._
";
    for _ in 0..2 {
        let out = import_plan(&server.addr, plan);
        assert!(out.status.success(), "{}", said(&out));
    }
    let mut c = Conn::open(&server.addr);
    let tasks = c.ask(&json!({"op": "list_tasks"}));
    let tasks = tasks["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 3, "{tasks:?}");
    let by_id = |id: &str| tasks.iter().find(|t| t["id"] == id).unwrap();
    assert_eq!(by_id("A-1")["state"], "open");
    assert_eq!(by_id("B-1")["state"], "waiting");
    assert_eq!(by_id("D-1")["state"], "open");
    assert_eq!(by_id("B-1")["blocked_by"][0]["id"], "A-1");

    for ready in ["A-1", "D-1"] {
        let reply = c.ask(&json!({"op":"claim_task","id":ready,"owner":"ann",
            "expected_version":0,"shows_brief":true}));
        assert_eq!(reply["claimed"], true, "{ready}: {reply}");
    }
    let blocked = c.ask(&json!({"op":"claim_task","id":"B-1","owner":"ann",
        "expected_version":0,"shows_brief":true}));
    assert_eq!(blocked["code"], "waiting", "{blocked}");

    // Changed text is one note, even when the same changed plan is imported again.
    let changed = plan.replace("Do B.", "Do B differently.");
    for _ in 0..2 {
        let out = import_plan(&server.addr, &changed);
        assert!(out.status.success(), "{}", said(&out));
    }
    let notes = c.ask(&json!({"op":"list_notes","task":"B-1"}));
    let notes = notes["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0]["body"]
            .as_str()
            .unwrap()
            .contains("Do B differently."),
        "{notes:?}"
    );

    // A new dependency is reported and its item left unchanged; the rest is imported.
    let new_dep = changed
        .replace("Do B differently.", "Do B again.")
        .replace("  _Depends on: A-1._", "  _Depends on: A-1, D-1._")
        + "- [ ] **G-1. New.** Do G.\n";
    let out = import_plan(&server.addr, &new_dep);
    assert!(!out.status.success(), "{}", said(&out));
    assert!(said(&out).contains("B-1"), "{}", said(&out));
    let task = c.ask(&json!({"op":"get_task","id":"B-1"}));
    assert_eq!(task["task"]["blocked_by"].as_array().unwrap().len(), 1);
    let notes = c.ask(&json!({"op":"list_notes","task":"B-1"}));
    assert_eq!(notes["notes"].as_array().unwrap().len(), 1, "{notes:?}");
    assert_eq!(
        c.ask(&json!({"op":"get_task","id":"G-1"}))["task"]["id"],
        "G-1"
    );

    // Ticking an item whose task is open is reported and leaves that task as it was.
    let ticked = changed
        .replace("- [ ] **A-1.", "- [x] **A-1.")
        .replace("Do B differently.", "Do B once more.")
        + "- [ ] **H-1. New.** Do H.\n";
    let out = import_plan(&server.addr, &ticked);
    assert!(!out.status.success(), "{}", said(&out));
    assert!(said(&out).contains("A-1"), "{}", said(&out));
    let task = c.ask(&json!({"op":"get_task","id":"A-1"}));
    assert_ne!(task["task"]["state"], "done");
    let notes = c.ask(&json!({"op":"list_notes","task":"B-1"}));
    assert_eq!(notes["notes"].as_array().unwrap().len(), 2, "{notes:?}");
    assert_eq!(
        c.ask(&json!({"op":"get_task","id":"H-1"}))["task"]["id"],
        "H-1"
    );

    // An item the reader marks not importable is not made.
    let broken = "\
- [ ] **E-1. Good.** Good.
- [ ] **F-1. Bad.** Bad.
  _Depends on: NOPE-1._
";
    let said = reports(&server.addr, broken);
    assert!(said.contains("plan line 3: unknown ID NOPE-1"), "{said}");
    assert!(c.ask(&json!({"op":"get_task","id":"E-1"}))["task"]["id"] == "E-1");
    assert!(c.ask(&json!({"op":"get_task","id":"F-1"}))["task"].is_null());

    // A malformed ticked item whose task is open does not block an importable one.
    let malformed_ticked = "\
- [x] **A-1. Broken.**\n  _Depends on: NOPE-1._
- [ ] **I-1. Fine.** Do I.
";
    reports(&server.addr, malformed_ticked);
    assert!(c.ask(&json!({"op":"get_task","id":"I-1"}))["task"]["id"] == "I-1");
}

fn imported(addr: &str, plan: &str) -> String {
    let out = import_plan(addr, plan);
    assert!(out.status.success(), "{plan}: {}", said(&out));
    String::from_utf8(out.stdout).unwrap()
}

/// Imports a plan of which something is reported: the command exits 1.
fn reports(addr: &str, plan: &str) -> String {
    let out = import_plan(addr, plan);
    assert_eq!(out.status.code(), Some(1), "{plan}: {}", said(&out));
    said(&out)
}

fn task(c: &mut Conn, id: &str) -> Value {
    c.ask(&json!({"op":"get_task","id":id}))["task"].clone()
}

fn absent(c: &mut Conn, ids: &[&str]) {
    for id in ids {
        assert!(task(c, id).is_null(), "{id} was made");
    }
}

fn links(c: &mut Conn, id: &str) -> Vec<String> {
    let task = task(c, id);
    let links = task["blocked_by"].as_array();
    let links = links.unwrap_or_else(|| panic!("there is no task {id}"));
    let mut ids: Vec<String> = links
        .iter()
        .map(|link| link["id"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    ids
}

fn notes(c: &mut Conn, id: &str) -> Vec<String> {
    let reply = c.ask(&json!({"op":"list_notes","task":id}));
    let notes = reply["notes"].as_array().unwrap();
    notes
        .iter()
        .map(|note| note["body"].as_str().unwrap().to_owned())
        .collect()
}

fn create(c: &mut Conn, id: &str, by: &str, blocked_by: &[&str]) {
    let reply = c.ask(
        &json!({"op":"create_task","id":id,"title":"T","created_by":by,
        "brief":"Do it.","blocked_by":blocked_by}),
    );
    assert_eq!(reply["created"], true, "{reply}");
}

fn finish(c: &mut Conn, id: &str) {
    let claim = c.ask(&json!({"op":"claim_task","id":id,"owner":"ann",
        "expected_version":0,"shows_brief":true}));
    assert_eq!(claim["claimed"], true, "{claim}");
    let finished = c.ask(&json!({"op":"finish_task","id":id,"owner":"ann",
        "version":1,"outcome":"done"}));
    assert_eq!(finished["finished"], true, "{finished}");
}

/// What the proxy does with a request.
enum Pass {
    On,
    Cut,
    Answer(&'static str),
}

/// Stands between the command and the server at `to`, so that a test can act between two
/// requests, cut the connection or answer in the server's place. It takes one connection.
fn proxy(to: &str, mut hook: impl FnMut(&Value) -> Pass + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let mut server = Conn::open(to);
    std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        let mut client = BufReader::new(socket);
        let mut line = String::new();
        while client.read_line(&mut line).unwrap() > 0 {
            let request: Value = serde_json::from_str(&line).unwrap();
            let reply = match hook(&request) {
                Pass::On => server.ask(&request).to_string(),
                Pass::Cut => return,
                Pass::Answer(reply) => reply.to_owned(),
            };
            let reply = format!("{reply}\n");
            client.get_mut().write_all(reply.as_bytes()).unwrap();
            line.clear();
        }
    });
    addr
}

const PAIR: &str = "\
- [ ] **A-1. T.** Do it.
- [ ] **B-1. T.** Do it.
  _Depends on: A-1._
";

#[test]
fn an_import_never_removes_a_link_when_a_ticked_item_cannot_be_read() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        imported(&server.addr, PAIR);
        let broken = PAIR.replace(
            "- [ ] **A-1. T.** Do it.",
            "- [x] **A-1. T.** Do it.\n  _Depends on: NOPE-1._",
        );
        reports(&server.addr, &broken);
        let mut c = Conn::open(&server.addr);
        assert_eq!(links(&mut c, "B-1"), ["A-1"], "{}", db.kind);
        assert_eq!(task(&mut c, "B-1")["state"], "waiting");
    }
}

#[test]
fn a_task_that_somebody_else_made_is_reported_and_not_touched() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        let mut c = Conn::open(&server.addr);
        create(&mut c, "GATE", "bob", &[]);
        create(&mut c, "A-1", "bob", &["GATE"]);
        let plan = "\
- [ ] **A-1. Other.** Something else.
- [ ] **B-1. T.** Do it.
  _Depends on: A-1._
- [ ] **C-1. T.** Do it.
  _Depends on: B-1._
- [ ] **D-1. T.** Do it.
";
        let said = reports(&server.addr, plan);
        for id in ["A-1", "B-1", "C-1"] {
            assert!(said.contains(id), "{id}: {said}");
        }
        assert_eq!(links(&mut c, "A-1"), ["GATE"], "{}", db.kind);
        assert!(notes(&mut c, "A-1").is_empty());
        absent(&mut c, &["B-1", "C-1"]);
        assert_eq!(task(&mut c, "D-1")["state"], "open");
    }
}

#[test]
fn an_older_copy_of_the_plan_is_accepted_after_a_blocker_is_done() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        imported(&server.addr, PAIR);
        let mut c = Conn::open(&server.addr);
        finish(&mut c, "A-1");
        let ticked = PAIR.replace("- [ ] **A-1.", "- [x] **A-1.");
        imported(&server.addr, &ticked);
        assert_eq!(links(&mut c, "B-1"), ["A-1"], "{}", db.kind);
        imported(&server.addr, PAIR);
        // B-2 is made while A-1 is ticked, so it has no link, and needs none later.
        let more = "- [ ] **B-2. T.** Do it.\n  _Depends on: A-1._\n";
        imported(&server.addr, &format!("{ticked}{more}"));
        assert!(links(&mut c, "B-2").is_empty());
        imported(&server.addr, &format!("{PAIR}{more}"));
    }
}

#[test]
fn a_dependency_that_the_plan_no_longer_names_is_reported_and_kept() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        imported(&server.addr, PAIR);
        let dropped = "- [ ] **A-1. T.** Do it.\n- [ ] **B-1. T.** Do it now.\n";
        let said = reports(&server.addr, dropped);
        assert!(said.contains("B-1") && said.contains("A-1"), "{said}");
        let mut c = Conn::open(&server.addr);
        assert_eq!(links(&mut c, "B-1"), ["A-1"], "{}", db.kind);
        assert!(notes(&mut c, "B-1").is_empty());
        // A finished blocker holds nothing up, so there is nothing to report.
        finish(&mut c, "A-1");
        imported(
            &server.addr,
            &dropped.replace("- [ ] **A-1.", "- [x] **A-1."),
        );
        assert_eq!(notes(&mut c, "B-1"), ["Do it now."]);
    }
}

#[test]
fn a_reported_item_does_not_keep_the_others_out() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        let plan = "- [ ] **B-1. T.** Do it.\n- [ ] **C-1. T.** Do it.\n";
        imported(&server.addr, plan);
        let new_link = format!("{plan}  _Depends on: B-1._\n- [ ] **N-1. T.** Do it.\n");
        let said = reports(&server.addr, &new_link);
        assert!(said.contains("C-1"), "{said}");
        let mut c = Conn::open(&server.addr);
        assert!(links(&mut c, "C-1").is_empty(), "{}", db.kind);
        assert_eq!(task(&mut c, "N-1")["state"], "open");

        let unreadable = "\
- [ ] **U-1. Bad.** Bad.
  _Depends on: NOPE-1._
- [ ] **D-1. T.** Do it.
  _Depends on: U-1._
- [ ] **E-1. T.** Do it.
  _Depends on: D-1._
- [ ] **G-2. T.** Do it.
";
        let said = reports(&server.addr, unreadable);
        assert!(said.contains("D-1") && said.contains("E-1"), "{said}");
        absent(&mut c, &["U-1", "D-1", "E-1"]);
        assert_eq!(task(&mut c, "G-2")["state"], "open");
    }
}

#[test]
fn a_cancelled_task_of_a_ticked_item_is_no_problem() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        imported(&server.addr, "- [ ] **A-1. T.** Do it.\n");
        let mut c = Conn::open(&server.addr);
        let reply = c.ask(&json!({"op":"cancel_task","id":"A-1","expected_version":0}));
        assert_eq!(reply["cancelled"], true, "{reply}");
        imported(&server.addr, &PAIR.replace("- [ ] **A-1.", "- [x] **A-1."));
        assert_eq!(task(&mut c, "B-1")["state"], "open", "{}", db.kind);
    }
}

#[test]
fn a_task_that_still_waits_for_a_cancelled_task_of_a_ticked_item_is_reported() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        imported(&server.addr, PAIR);
        let mut c = Conn::open(&server.addr);
        let reply = c.ask(&json!({"op":"cancel_task","id":"A-1","expected_version":0}));
        assert_eq!(reply["cancelled"], true, "{reply}");
        let ticked = PAIR.replace("- [ ] **A-1.", "- [x] **A-1.");
        let said = reports(&server.addr, &ticked);
        assert!(said.contains("B-1") && said.contains("A-1"), "{said}");
        assert_eq!(links(&mut c, "B-1"), ["A-1"], "{}", db.kind);
        let reply = c.ask(&json!({"op":"remove_blocker","id":"B-1","blocker":"A-1"}));
        assert_eq!(reply["removed"], true, "{reply}");
        imported(&server.addr, &ticked);
    }
}

#[test]
fn a_new_task_waits_for_a_ticked_item_whose_task_is_still_open() {
    let ticked = PAIR.replace("- [ ] **A-1.", "- [x] **A-1.");
    for db in Database::all() {
        let server = Server::start(&db.url);
        imported(&server.addr, "- [ ] **A-1. T.** Do it.\n");
        let said = reports(&server.addr, &ticked);
        assert!(said.contains("A-1"), "{said}");
        let mut c = Conn::open(&server.addr);
        assert_eq!(links(&mut c, "B-1"), ["A-1"], "{}", db.kind);
        assert_eq!(task(&mut c, "B-1")["state"], "waiting");
    }
}

#[test]
fn a_done_task_gets_no_note() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        imported(&server.addr, "- [ ] **A-1. T.** Do it.\n");
        let mut c = Conn::open(&server.addr);
        finish(&mut c, "A-1");
        imported(&server.addr, "- [ ] **A-1. T.** Do it now.\n");
        assert!(notes(&mut c, "A-1").is_empty(), "{}", db.kind);
    }
}

#[test]
fn only_the_notes_of_an_import_say_what_the_plan_said() {
    let changed = "- [ ] **A-1. T.** Do it now.\n";
    for db in Database::all() {
        let server = Server::start(&db.url);
        imported(&server.addr, "- [ ] **A-1. T.** Do it.\n");
        imported(&server.addr, changed);
        let mut c = Conn::open(&server.addr);
        for (id, author) in [("plan-by-bob", "bob"), ("by-hand", "harbormaster")] {
            let reply = c.ask(&json!({"op":"insert_note_on_task","id":id,"ts":now() + 60,
                "author":author,"kind":"observation","body":"Something else.","task":"A-1"}));
            assert_eq!(reply["ok"], true, "{reply}");
            imported(&server.addr, changed);
            let notes = notes(&mut c, "A-1");
            assert_eq!(notes.last().unwrap(), "Something else.", "{}", db.kind);
        }
        assert_eq!(notes(&mut c, "A-1").len(), 3);
    }
}

#[test]
fn a_note_that_the_server_does_not_confirm_is_an_error() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        imported(&server.addr, "- [ ] **A-1. T.** Do it.\n");
        let addr = proxy(&server.addr, |request| {
            if request["op"] == "insert_note_on_task" {
                Pass::Answer("{}")
            } else {
                Pass::On
            }
        });
        let said = reports(&addr, "- [ ] **A-1. T.** Do it now.\n");
        assert!(said.contains("did not say ok"), "{}: {said}", db.kind);
    }
}

#[test]
fn notes_that_differ_only_in_the_title_have_their_own_ids() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        imported(&server.addr, "- [ ] **A-1. T.** Do it.\n");
        let ids = ["One", "Two"].map(|title| {
            let (sent, id) = std::sync::mpsc::channel();
            let addr = proxy(&server.addr, move |request| {
                if request["op"] != "insert_note_on_task" {
                    return Pass::On;
                }
                sent.send(request["id"].clone()).unwrap();
                Pass::Answer(r#"{"ok":true}"#)
            });
            imported(&addr, &format!("- [ ] **A-1. {title}.** Do it.\n"));
            id.try_recv().unwrap()
        });
        assert_ne!(ids[0], ids[1], "{}", db.kind);
    }
}

#[test]
fn a_plan_of_which_nothing_can_be_read_makes_nothing() {
    let plan = "```\n- [ ] **A-1. T.** Do it.\n```\n";
    for db in Database::all() {
        let server = Server::start(&db.url);
        let said = reports(&server.addr, plan);
        assert!(said.contains("plan line 1: "), "{said}");
        assert!(said.contains("nothing was imported"), "{said}");
        let mut c = Conn::open(&server.addr);
        absent(&mut c, &["A-1"]);
    }
}

#[test]
fn an_id_used_twice_never_counts_as_finished() {
    let open = "- [ ] **D-1. T.** Do it.\n";
    let ticked = "- [x] **D-1. T.** Do it.\n";
    let rest = "- [ ] **E-1. T.** Do it.\n  _Depends on: D-1._\n";
    for db in Database::all() {
        let server = Server::start(&db.url);
        let mut c = Conn::open(&server.addr);
        for plan in [
            format!("{open}{ticked}{rest}"),
            format!("{ticked}{open}{rest}"),
        ] {
            let said = reports(&server.addr, &plan);
            assert!(said.contains("E-1 waits for D-1"), "{}: {said}", db.kind);
            absent(&mut c, &["D-1", "E-1"]);
        }
    }
}

#[test]
fn a_task_made_while_the_import_ran_is_compared_with_the_item() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        let mut other = Conn::open(&server.addr);
        let addr = proxy(&server.addr, move |request| {
            if request["op"] == "create_task" && request["id"] == "B-1" {
                create(&mut other, "B-1", "harbormaster", &[]);
            }
            Pass::On
        });
        let plan = format!("{PAIR}- [ ] **C-1. T.** Do it.\n");
        let said = reports(&addr, &plan);
        assert!(said.contains("B-1") && said.contains("A-1"), "{said}");
        let mut c = Conn::open(&server.addr);
        assert!(links(&mut c, "B-1").is_empty(), "{}", db.kind);
        assert_eq!(task(&mut c, "C-1")["state"], "open");
    }
}

#[test]
fn an_interrupted_import_is_finished_by_the_next() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        let addr = proxy(&server.addr, |request| {
            if request["id"] == "B-1" {
                Pass::Cut
            } else {
                Pass::On
            }
        });
        reports(&addr, PAIR);
        let mut c = Conn::open(&server.addr);
        absent(&mut c, &["B-1"]);
        imported(&server.addr, PAIR);
        assert_eq!(links(&mut c, "B-1"), ["A-1"], "{}", db.kind);
    }
}

#[test]
fn what_an_item_waits_for_is_made_before_it_and_a_circle_is_left_out() {
    let plan = "\
- [ ] **C-1. T.** Do it.
  _Depends on: B-1._
- [ ] **B-1. T.** Do it.
  _Depends on: A-1._
- [ ] **A-1. T.** Do it.
- [ ] **X-1. T.** Do it.
  _Depends on: Y-1._
- [ ] **Y-1. T.** Do it.
  _Depends on: X-1._
- [ ] **Z-1. T.** Do it.
  _Depends on: X-1._
";
    for db in Database::all() {
        let server = Server::start(&db.url);
        let said = reports(&server.addr, plan);
        assert!(said.contains("Z-1 waits for X-1"), "{said}");
        let mut c = Conn::open(&server.addr);
        assert_eq!(links(&mut c, "C-1"), ["B-1"], "{}", db.kind);
        assert_eq!(links(&mut c, "B-1"), ["A-1"]);
        absent(&mut c, &["X-1", "Y-1", "Z-1"]);
    }
}

#[test]
fn the_newest_note_has_the_text_of_the_plan_also_when_it_goes_back() {
    let v = |title: &str, text: &str| format!("- [ ] **A-1. {title}.** {text}\n");
    for db in Database::all() {
        let server = Server::start(&db.url);
        let mut c = Conn::open(&server.addr);
        imported(&server.addr, &v("T", "one"));
        let mut written = 0;
        for text in ["two", "one", "two", "three", "two"] {
            for _ in 0..2 {
                imported(&server.addr, &v("T", text));
            }
            written += 1;
            let notes = notes(&mut c, "A-1");
            assert_eq!(notes.len(), written, "{}: {notes:?}", db.kind);
            assert_eq!(notes.last().unwrap(), text, "{notes:?}");
        }
        for (title, says) in [("New", "New"), ("T", "T")] {
            for _ in 0..2 {
                imported(&server.addr, &v(title, "two"));
            }
            written += 1;
            let notes = notes(&mut c, "A-1");
            assert_eq!(notes.len(), written, "{}: {notes:?}", db.kind);
            let body = format!("The plan changed the title to: {says}\n\ntwo");
            assert_eq!(notes.last().unwrap(), &body);
        }
    }
}

#[test]
fn a_refusal_names_the_item_and_the_others_are_imported() {
    let long = "L".repeat(1025);
    let plan = format!(
        "- [ ] **N-1. T.** Do\0it.\n- [ ] **D-1. T.** Do it.\n  _Depends on: N-1._\n\
         - [ ] **{long}. T.** Do it.\n- [ ] **G-1. T.** Do it.\n"
    );
    for db in Database::all() {
        let server = Server::start(&db.url);
        let said = reports(&server.addr, &plan);
        assert!(
            said.contains("N-1: the server refused"),
            "{}: {said}",
            db.kind
        );
        assert!(said.contains("D-1 waits for N-1"), "{said}");
        assert!(
            said.contains(&format!("{long}: the server refused")),
            "{said}"
        );
        let mut c = Conn::open(&server.addr);
        absent(&mut c, &["N-1", "D-1"]);
        assert_eq!(task(&mut c, "G-1")["state"], "open");
    }
}

#[test]
fn a_server_without_links_is_told_apart_before_anything_is_made() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        // What 0.2.0-alpha.2 answers to a request it does not know.
        let addr = proxy(&server.addr, |request| {
            if request["op"] == "list_repos" {
                Pass::Answer(r#"{"error":"bad request: unknown variant `list_repos`"}"#)
            } else {
                Pass::On
            }
        });
        let said = reports(&addr, PAIR);
        assert!(said.contains("too old"), "{}: {said}", db.kind);
        absent(&mut Conn::open(&server.addr), &["A-1", "B-1"]);
    }
}

#[test]
fn an_import_says_what_it_did() {
    for db in Database::all() {
        let server = Server::start(&db.url);
        let summary = |made, noted, unchanged| {
            format!(
                "tasks made: {made}, notes written: {noted}, items left unchanged: {unchanged}\n"
            )
        };
        assert_eq!(imported(&server.addr, ""), summary(0, 0, 0), "{}", db.kind);
        assert_eq!(imported(&server.addr, PAIR), summary(2, 0, 0));
        assert_eq!(imported(&server.addr, PAIR), summary(0, 0, 2));
        let changed = PAIR.replacen("Do it.", "Do it well.", 1);
        assert_eq!(imported(&server.addr, &changed), summary(0, 1, 1));
    }
}

#[test]
fn imports_at_the_same_moment_all_succeed_and_write_one_note() {
    let changed = PAIR.replace("Do it.", "Do it well.");
    for db in Database::all() {
        let server = Server::start(&db.url);
        for plan in [PAIR, &changed] {
            std::thread::scope(|scope| {
                for _ in 0..6 {
                    scope.spawn(|| imported(&server.addr, plan));
                }
            });
        }
        let mut c = Conn::open(&server.addr);
        assert_eq!(links(&mut c, "B-1"), ["A-1"], "{}", db.kind);
        assert_eq!(notes(&mut c, "B-1"), ["Do it well."]);
    }
}

/// The whole way of a lesson: proposed, read by a person, added to the file, shown.
#[test]
fn a_lesson_is_shown_once_its_line_is_added_to_the_file() {
    for db in Database::all() {
        let approved = db.dir.file("approved");
        std::fs::write(&approved, "").unwrap();
        let mut program = Command::new(PROGRAM);
        program.args([&db.url, "127.0.0.1:0"]);
        let server = Server::from(program.env("HARBORMASTER_LESSONS", &approved));
        let mut c = Conn::open(&server.addr);
        for request in [
            json!({"op":"insert_task","id":"t1","title":"x"}),
            json!({"op":"report_failure","id":"f1","task":"t1","claim_version":1,
                "kind":"test","author":"ann","summary":"broke"}),
            json!({"op":"propose_lesson","id":"l1","failure":"f1","repo":"web",
                "paths":["é.rs"],"text":"Wait \"30\" seconds.\nThen look.","test":null}),
        ] {
            assert_eq!(c.ask(&request), json!({"ok":true}), "{}", db.kind);
        }
        let show = json!({"op":"show_lessons","repo":"web"});
        assert_eq!(c.ask(&show), json!({"lessons":[]}), "{}", db.kind);

        let (line, said) = tells(&["approve-lesson", &server.addr, "l1"]);
        assert!(said.contains("HARBORMASTER_LESSONS"), "{said}");
        assert_eq!(c.ask(&show), json!({"lessons":[]}), "it only prints");
        std::fs::write(&approved, line).unwrap();
        let shown = c.ask(&show);
        assert_eq!(shown["lessons"][0]["id"], "l1", "{}: {shown}", db.kind);
        assert_eq!(shown["lessons"][0]["times_shown"], 1, "{shown}");

        let error = fails(&["approve-lesson", &server.addr, "l1 "]);
        assert_eq!(error, "harbormaster: there is no lesson \"l1\\u{20}\"\n");
    }
    const OLD: &str = "{\"error\":\"bad request: unknown variant `get_lesson`, expected `x`\"}\n";
    let error = fails(&["approve-lesson", &scripted_server(&[OLD]), "l1"]);
    assert!(error.contains("the server is too old for this"), "{error}");
    let other = scripted_server(&["{\"lesson\":{\"id\":\"l1\"}}\n"]);
    let error = fails(&["approve-lesson", &other, "l1"]);
    assert!(error.contains("is not a harbormaster server"), "{error}");
}

/// The line is made of the six fields that the writer chose. What else the server tells is left
/// out, and a reply that lacks one of them gives no line.
#[test]
fn approve_lesson_prints_the_six_fields_and_no_line_without_one_of_them() {
    let six = json!({"id":"l1","failure":"f1","repo":"web","paths":[],"text":"Wait.","test":null});
    let ask = |lesson: &Value| {
        let reply = format!("{}\n", json!({"lesson": lesson}));
        scripted_server(vec![reply].leak())
    };
    let mut told = six.clone();
    told["state"] = json!("new");
    told["times_shown"] = json!(1);
    told["later"] = json!("x");
    let (line, _) = tells(&["approve-lesson", &ask(&told), "l1"]);
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), six);

    for field in ["id", "failure", "repo", "paths", "text", "test"] {
        let mut lacks = told.clone();
        lacks.as_object_mut().unwrap().remove(field);
        let error = fails(&["approve-lesson", &ask(&lacks), "l1"]);
        assert!(
            error.contains("is not a harbormaster server"),
            "{field}: {error}"
        );
    }
}

/// A server must start all the same, and say why no lesson is shown.
#[test]
fn a_server_whose_file_of_lessons_cannot_be_used_says_so_at_the_start() {
    let missing = Dir::new("lessons").file("missing");
    let mut child = Command::new(PROGRAM)
        .args(["turso://:memory:", "127.0.0.1:0"])
        .env("HARBORMASTER_LESSONS", &missing)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = BufReader::new(child.stderr.take().unwrap());
    let lines: Vec<_> = stderr.lines().take(3).map(Result::unwrap).collect();
    let _ = child.kill();
    let _ = child.wait();
    assert!(lines[0].contains("no lesson will be shown"), "{lines:?}");
    assert!(lines[0].contains(&missing), "{lines:?}");
    assert!(lines[1].contains("empty board"), "{lines:?}");
    assert!(lines[2].contains("listening"), "{lines:?}");
}

/// Longer than tokio keeps a thread for blocking work that has nothing to do.
#[cfg(target_os = "linux")]
const BLOCKING_THREADS_END: Duration = Duration::from_secs(12);

/// `prlimit` sets the limit of the running server: with it, the server can start no thread.
/// For root the limit does not count.
#[cfg(target_os = "linux")]
#[test]
fn a_backup_comes_whole_from_a_server_that_gets_no_new_thread() {
    let databases: Vec<_> = Database::all().collect();
    let servers: Vec<_> = databases
        .iter()
        .map(|db| {
            let file = db.dir.file("in.jsonl");
            write(&file, &large_board(300));
            succeeds(&["restore", &file, &db.url]);
            Server::start(&db.url)
        })
        .collect();
    std::thread::sleep(BLOCKING_THREADS_END);
    for (db, server) in databases.iter().zip(&servers) {
        let pid = server.child.id().to_string();
        let limited = Command::new("prlimit")
            .args(["--pid", &pid, "--nproc=1"])
            .status()
            .expect("run prlimit");
        assert!(limited.success());
        let out = db.dir.file("out.jsonl");
        succeeds(&["backup", &server.addr, &out]);
        let board = read(&out);
        assert_eq!(
            (board.tasks.len(), board.notes.len()),
            (300, 300),
            "{}",
            db.kind
        );
    }
}
