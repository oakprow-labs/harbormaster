//! Crash, race and restart checks against the real server binary.
//!
//! The invariants: a note the server acknowledged is never lost, an id is
//! never stored twice, and a task has exactly one winner per claim. An acknowledged
//! assignment is never lost, and none is there by half. A reply that hangs or is
//! dropped while the server runs is a failure too.
//! `HM_CRASH_CYCLES` and `HM_CYCLE_MS` stretch the crash tests into a soak run.

mod hang;

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crewlog::{PgStore, Store};
use serde_json::{Value, json};

struct Server {
    child: Child,
    addr: String,
}

impl Server {
    /// Starts the binary itself, so that a kill reaches the server.
    fn start(url: &str) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_harbormaster"));
        command.args([url, "127.0.0.1:0"]);
        Self::spawn(command)
    }

    /// Starts the server and closes the pipe it logs to, as when a log collector dies.
    fn start_without_log(url: &str) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_harbormaster"));
        command.args([url, "127.0.0.1:0"]);
        Self::spawn_with_log(command).0
    }

    /// Starts the server with a file size limit, which only a shell can set.
    /// `exec` leaves no shell between the test and the server.
    #[cfg(unix)]
    fn start_with_file_limit(url: &str, blocks: u64) -> Self {
        let limit = format!("trap '' XFSZ; ulimit -f {blocks}");
        Self::spawn(under_shell_limit(&limit, url))
    }

    fn spawn(command: Command) -> Self {
        let (server, mut stderr) = Self::spawn_with_log(command);
        std::thread::spawn(move || {
            let mut sink = String::new();
            while stderr.read_line(&mut sink).unwrap_or(0) > 0 {
                sink.clear();
            }
        });
        server
    }

    fn spawn_with_log(mut command: Command) -> (Self, BufReader<ChildStderr>) {
        let mut child = command
            .env("HARBORMASTER_CHECKPOINT_SECS", "1")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut said = String::new();
        while !said.contains("listening on ") && stderr.read_line(&mut said).unwrap() > 0 {}
        assert!(said.contains("listening"), "server said: {said:?}");
        let addr = said.trim().rsplit(' ').next().unwrap().to_owned();
        (Self { child, addr }, stderr)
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

/// The server behind a shell that first sets a limit on it.
#[cfg(unix)]
fn under_shell_limit(limit: &str, url: &str) -> Command {
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(format!("{limit} || exit 1; exec \"$0\" \"$1\" 127.0.0.1:0"))
        .args([env!("CARGO_BIN_EXE_harbormaster"), url]);
    command
}

/// The lines of the log that contain `part`, as they come.
fn lines_with(log: BufReader<ChildStderr>, part: &'static str) -> Receiver<String> {
    let (found, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in log.lines().map_while(Result::ok) {
            if line.contains(part) {
                // The test may have all it needs. The pipe is read all the same.
                let _ = found.send(line);
            }
        }
    });
    lines
}

struct Conn {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl Conn {
    fn open(addr: &str) -> std::io::Result<Self> {
        let s = TcpStream::connect(addr)?;
        let reader = s.try_clone()?;
        reader.set_read_timeout(Some(Duration::from_secs(20)))?;
        Ok(Self {
            reader: BufReader::new(reader),
            writer: s,
        })
    }

    fn ask(&mut self, req: &Value) -> std::io::Result<Value> {
        self.writer.write_all(format!("{req}\n").as_bytes())?;
        self.reply()
    }

    fn reply(&mut self) -> std::io::Result<Value> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        serde_json::from_str(&line).map_err(std::io::Error::other)
    }
}

/// Whether a call failed because its reply never came, not because the connection
/// ended. Unix reports the first of these kinds, Windows the second.
fn timed_out(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{TimedOut, WouldBlock};
    matches!(e.kind(), WouldBlock | TimedOut)
}

/// A reply that is no refusal, so that a race test does not report one as a task
/// without a winner.
fn accepted(reply: Value) -> Value {
    assert!(reply["error"].is_null(), "refused: {reply}");
    reply
}

/// The database a test runs on: a fresh Turso file, or, when
/// `HARBORMASTER_TEST_PG_URL` is set, a fresh schema in that Postgres
/// (`psql` creates it; `HARBORMASTER_TEST_PSQL` names the binary).
fn db_url(name: &str) -> String {
    let Ok(base) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
        return format!("turso://{}", scratch(name).display());
    };
    let schema = schema_name(name);
    psql(
        &base,
        &format!("DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema}"),
    );
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}options=-csearch_path%3D{schema}")
}

fn schema_name(name: &str) -> String {
    format!("hm_{}_{}", name.replace('-', "_"), std::process::id())
}

fn psql(base: &str, sql: &str) -> String {
    let psql = std::env::var("HARBORMASTER_TEST_PSQL").unwrap_or_else(|_| "psql".into());
    let out = Command::new(psql)
        .args([base, "-qAt", "-v", "ON_ERROR_STOP=1", "-c", sql])
        .output()
        .expect("run psql");
    assert!(
        out.status.success(),
        "psql: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hm-rel-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("crew.db")
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn note(id: &str, i: u64) -> Value {
    json!({"op":"insert_note","id":id,"ts":i,"author":"w","kind":"k","body":"x".repeat(200)})
}

/// Every id in `acked` must come back from the server, and the store must
/// hold no note that was never sent.
fn check_notes(addr: &str, acked: &BTreeSet<String>, sent: &BTreeSet<String>) {
    let mut c = Conn::open(addr).unwrap();
    for id in acked {
        let r = c.ask(&json!({"op":"get_note","id":id})).unwrap();
        assert!(!r["note"].is_null(), "acknowledged note {id} was lost: {r}");
    }
    let count = c.ask(&json!({"op":"count_notes"})).unwrap()["count"]
        .as_u64()
        .unwrap();
    let found = u64::try_from(sent.len()).unwrap();
    assert!(
        count >= u64::try_from(acked.len()).unwrap() && count <= found,
        "{count} notes stored, {} acknowledged, {found} sent",
        acked.len()
    );
}

type Ids = Arc<Mutex<BTreeSet<String>>>;

fn is_done(request: &Value, reply: &Value) -> bool {
    let key = match request["op"].as_str() {
        Some("assign_task") => "assigned",
        Some("claim_task") => "claimed",
        Some("create_task") => "created",
        Some("finish_task") => "finished",
        _ => "ok",
    };
    reply[key] == true
}

/// A client that writes until a call fails.
struct Writer {
    acked: Ids,
    thread: JoinHandle<std::io::Error>,
}

impl Writer {
    /// Writes notes.
    fn start(c: Conn, prefix: &str, sent: &Ids, acked: &Ids) -> Self {
        let (prefix, sent) = (prefix.to_owned(), Arc::clone(sent));
        let mut i = 0;
        Self::send(c, acked, move || {
            let id = format!("{prefix}-n{i}");
            sent.lock().unwrap().insert(id.clone());
            let request = note(&id, i);
            i += 1;
            (id, request)
        })
    }

    /// Sends the requests that `next` gives, each with an id to remember once the reply
    /// says true.
    fn send(
        mut c: Conn,
        acked: &Ids,
        mut next: impl FnMut() -> (String, Value) + Send + 'static,
    ) -> Self {
        let acks = Arc::clone(acked);
        let thread = std::thread::spawn(move || {
            loop {
                let (id, request) = next();
                match c.ask(&request) {
                    Ok(r) if is_done(&request, &r) => acks.lock().unwrap().insert(id),
                    Ok(refusal) => return std::io::Error::other(refusal.to_string()),
                    Err(e) => return e,
                };
            }
        });
        Self {
            acked: Arc::clone(acked),
            thread,
        }
    }

    /// Waits for another acknowledgement. The error is the call that failed instead: a
    /// reply that hung or was dropped, or a refusal.
    fn next_ack(self) -> std::io::Result<Self> {
        let seen = self.acked.lock().unwrap().len();
        while !self.thread.is_finished() {
            if self.acked.lock().unwrap().len() > seen {
                return Ok(self);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Err(self.thread.join().unwrap())
    }
}

/// Lets `writer` write for a while, then kills the server in the middle of a write.
fn kill_in_a_write(mut server: Server, writer: Writer, cycle: u64) {
    std::thread::sleep(Duration::from_millis(env_u64("HM_CYCLE_MS", 400)));
    // Only a reply that the kill itself interrupts may be missing.
    let answers = "the server must answer until the kill";
    let writer = writer.next_ack().expect(answers);
    let acked_at = Instant::now();
    let writer = writer.next_ack().expect(answers);
    let write = acked_at.elapsed();
    // The kills hit different moments of a write, however long one takes here.
    std::thread::sleep(write * u32::try_from(cycle % 5).unwrap() / 4);
    server.kill9();
    writer.thread.join().unwrap();
}

#[test]
fn kill_9_during_writes_loses_no_acknowledged_note() {
    let db = db_url("kill9");
    let (sent, acked) = (Ids::default(), Ids::default());
    for cycle in 0..env_u64("HM_CRASH_CYCLES", 5) {
        let server = Server::start(&db);
        {
            let (a, s) = (acked.lock().unwrap(), sent.lock().unwrap());
            check_notes(&server.addr, &a, &s);
        }
        let c = Conn::open(&server.addr).unwrap();
        let writer = Writer::start(c, &format!("c{cycle}"), &sent, &acked);
        kill_in_a_write(server, writer, cycle);
    }
    let server = Server::start(&db);
    let (a, s) = (acked.lock().unwrap(), sent.lock().unwrap());
    assert!(!a.is_empty(), "the writer never got an acknowledgement");
    check_notes(&server.addr, &a, &s);
}

/// Whom the one task of the next test is for at `version`, and who holds it. Of four
/// versions the second is a claim, which ends at once, and the others are assignments.
fn assignee_and_owner(version: i64) -> (Option<String>, Option<String>) {
    let claimed = version % 4 == 1;
    let since = version - i64::from(claimed);
    let assignee = (since % 3 != 0).then(|| format!("pc{since}"));
    let session = |name: &String| format!("{name}/ann");
    let owner = claimed.then(|| assignee.as_ref().map_or("box".into(), session));
    (assignee, owner)
}

/// The request that brings the task to `version`.
fn change_to(version: i64) -> Value {
    let from = version - 1;
    match assignee_and_owner(version) {
        (_, Some(owner)) => {
            json!({"op":"claim_task","id":"t","owner":owner,"expected_version":from,"ttl":0})
        }
        (assignee, None) => {
            json!({"op":"assign_task","id":"t","assignee":assignee,"expected_version":from})
        }
    }
}

#[test]
fn kill_9_during_assignments_loses_none_that_was_acknowledged_and_leaves_none_by_half() {
    let db = db_url("assign");
    let acked = Ids::default();
    let mut server = Server::start(&db);
    let mut c = Conn::open(&server.addr).unwrap();
    let r = c.ask(&json!({"op":"insert_task","id":"t","title":"x"}));
    assert_eq!(r.unwrap()["ok"], true);
    let mut version = 0;
    for cycle in 0..env_u64("HM_CRASH_CYCLES", 5) {
        let c = Conn::open(&server.addr).unwrap();
        let writer = Writer::send(c, &acked, move || {
            version += 1;
            (version.to_string(), change_to(version))
        });
        kill_in_a_write(server, writer, cycle);

        server = Server::start(&db);
        let mut c = Conn::open(&server.addr).unwrap();
        let t = c.ask(&json!({"op":"get_task","id":"t"})).unwrap()["task"].take();
        version = t["version"].as_i64().unwrap();
        let told = acked
            .lock()
            .unwrap()
            .iter()
            .map(|v| v.parse().unwrap())
            .max();
        let told: i64 = told.unwrap();
        assert!(version == told || version == told + 1, "told {told}: {t}");
        let (assignee, owner) = assignee_and_owner(version);
        assert_eq!(t["assignee"], json!(assignee), "{t}");
        assert_eq!(t["owner"], json!(owner), "{t}");
        let state = if owner.is_some() { "claimed" } else { "open" };
        assert_eq!(t["state"], state, "{t}");
        assert_eq!(t["lease_until"].is_null(), owner.is_none(), "{t}");
    }
}

/// Task `n` of a chain, whose order as text is that of the numbers.
fn link(n: usize) -> String {
    format!("t{n:09}")
}

/// The write that follows `stored` writes to a chain of tasks, each of which is created,
/// claimed and finished before the next one.
fn next_in_chain(stored: usize) -> Value {
    let n = stored / 3;
    let id = link(n);
    match stored % 3 {
        0 => {
            let blockers: Vec<_> = n.checked_sub(1).map(link).into_iter().collect();
            json!({"op":"create_task","id":id,"title":"x","created_by":"lead","blocked_by":blockers})
        }
        1 => json!({"op":"claim_task","id":id,"owner":"ann","expected_version":0}),
        _ => json!({"op":"finish_task","id":id,"owner":"ann","version":1,"outcome":"done"}),
    }
}

/// How many writes the chain on the board holds. Fails if a task is not behind the one
/// before it, lost its blocker, or has a claim that its owner cannot finish.
fn writes_in_chain(addr: &str) -> usize {
    let reply = Conn::open(addr).unwrap().ask(&json!({"op":"list_tasks"}));
    let reply = accepted(reply.unwrap());
    let tasks = reply["tasks"].as_array().unwrap();
    let mut stored = 0;
    for (n, t) in tasks.iter().enumerate() {
        assert_eq!(t["id"], link(n), "{t}");
        let blockers: Vec<_> = t["blocked_by"].as_array().unwrap().iter().collect();
        let blockers: Vec<_> = blockers.iter().map(|b| b["id"].clone()).collect();
        let before: Vec<_> = n.checked_sub(1).map(link).into_iter().collect();
        assert_eq!(json!(blockers), json!(before), "{t}");
        assert_eq!(stored, 3 * n, "{t} comes after a task that is not done");
        stored += match t["state"].as_str().unwrap() {
            "open" => 1,
            "claimed" => {
                assert_eq!(
                    (&t["owner"], &t["version"]),
                    (&json!("ann"), &json!(1)),
                    "{t}"
                );
                2
            }
            "done" => 3,
            _ => panic!("{t}"),
        };
    }
    stored
}

#[test]
fn kill_9_during_a_chain_of_tasks_loses_no_acknowledged_step() {
    let db = db_url("chain");
    let mut urls = vec![db.clone()];
    if db.starts_with("turso://") {
        urls.push(format!("{}?mvcc", db.replace("crew.db", "mvcc.db")));
    }
    for url in urls {
        let acked = Ids::default();
        let mut server = Server::start(&url);
        let mut stored = 0;
        for cycle in 0..env_u64("HM_CRASH_CYCLES", 5) {
            let c = Conn::open(&server.addr).unwrap();
            let writer = Writer::send(c, &acked, move || {
                let request = next_in_chain(stored);
                stored += 1;
                (format!("{stored:09}"), request)
            });
            kill_in_a_write(server, writer, cycle);

            server = Server::start(&url);
            stored = writes_in_chain(&server.addr);
            let told: usize = acked.lock().unwrap().last().unwrap().parse().unwrap();
            assert!(
                stored == told || stored == told + 1,
                "{url}: told {told}, stored {stored}"
            );
        }
    }
}

#[test]
fn many_claimers_racing_for_many_tasks_give_each_task_one_winner() {
    let db = db_url("race");
    let server = Server::start(&db);
    let tasks = env_u64("HM_RACE_TASKS", 150);
    let claimers = 12;
    let mut setup = Conn::open(&server.addr).unwrap();
    for t in 0..tasks {
        let r = setup
            .ask(&json!({"op":"insert_task","id":format!("t{t}"),"title":"race"}))
            .unwrap();
        assert_eq!(accepted(r)["ok"], true);
    }
    let wins: Vec<_> = (0..claimers)
        .map(|k| {
            let addr = server.addr.clone();
            std::thread::spawn(move || {
                let mut c = Conn::open(&addr).unwrap();
                let mut won = Vec::new();
                for t in 0..tasks {
                    let r = c
                        .ask(&json!({"op":"claim_task","id":format!("t{t}"),
                            "owner":format!("w{k}"),"expected_version":0}))
                        .unwrap();
                    if accepted(r)["claimed"] == true {
                        won.push(t);
                    }
                }
                won
            })
        })
        .collect();
    let mut owner_of = vec![0usize; usize::try_from(tasks).unwrap()];
    for h in wins {
        for t in h.join().unwrap() {
            owner_of[usize::try_from(t).unwrap()] += 1;
        }
    }
    assert!(
        owner_of.iter().all(|n| *n == 1),
        "every task needs exactly one winner: {owner_of:?}"
    );
    let mut c = Conn::open(&server.addr).unwrap();
    for t in 0..tasks {
        let r = c
            .ask(&json!({"op":"get_task","id":format!("t{t}")}))
            .unwrap();
        assert_eq!(r["task"]["state"], "claimed");
        assert_eq!(r["task"]["version"], 1, "one claim bumps the version once");
    }
}

#[test]
fn a_restart_between_requests_loses_nothing_and_the_old_connection_fails_cleanly() {
    let db = db_url("restart");
    let mut server = Server::start(&db);
    let mut c = Conn::open(&server.addr).unwrap();
    assert_eq!(c.ask(&note("before", 1)).unwrap()["ok"], true);
    server.kill9();
    let during = c.ask(&note("during", 2));
    assert!(
        during.as_ref().is_err_and(|e| !timed_out(e)),
        "a dead server must end the connection: {during:?}"
    );
    let server = Server::start(&db);
    let mut fresh = Conn::open(&server.addr).unwrap();
    assert!(!fresh.ask(&json!({"op":"get_note","id":"before"})).unwrap()["note"].is_null());
    assert_eq!(fresh.ask(&note("after", 3)).unwrap()["ok"], true);
}

/// Open, claimed, done and failed tasks with their leases and links, and the repo limits,
/// are the same after `kill -9` and a new start.
#[test]
fn claims_leases_links_and_limits_are_the_same_after_kill_9() {
    let db = db_url("same-board");
    let mut server = Server::start(&db);
    let mut c = Conn::open(&server.addr).unwrap();
    let mut ask = |request: Value| accepted(c.ask(&request).unwrap());
    ask(json!({"op":"set_repo_limit","repo":"web","limit":3}));
    for id in ["held", "renewed", "released", "done", "failed"] {
        ask(json!({"op":"create_task","id":id,"title":"x","created_by":"lead","repo":"web"}));
    }
    ask(
        json!({"op":"create_task","id":"waits","title":"x","created_by":"lead",
        "blocked_by":["held"]}),
    );
    let mut claim = |id: &str, then: Option<Value>| {
        let r = ask(json!({"op":"claim_task_leased","id":id,"owner":"ann",
            "expected_version":0,"ttl":600}));
        assert_eq!(r["claimed"], true, "{id}: {r}");
        if let Some(mut request) = then {
            (request["id"], request["owner"], request["version"]) =
                (id.into(), "ann".into(), 1.into());
            ask(request);
        }
    };
    claim("held", None);
    claim("renewed", Some(json!({"op":"renew_lease","ttl":3600})));
    claim("released", Some(json!({"op":"release_task"})));
    claim("done", Some(json!({"op":"finish_task","outcome":"done"})));
    claim(
        "failed",
        Some(json!({"op":"finish_task","outcome":"failed"})),
    );
    let board = |addr: &str| {
        let mut c = Conn::open(addr).unwrap();
        ["list_tasks", "list_repos"].map(|op| accepted(c.ask(&json!({"op":op})).unwrap()))
    };
    let before = board(&server.addr);
    assert_eq!(before[0]["tasks"].as_array().unwrap().len(), 6);
    server.kill9();
    server = Server::start(&db);
    assert_eq!(board(&server.addr), before);
}

#[cfg(unix)]
#[test]
fn a_full_disk_gives_errors_not_corruption_and_acknowledged_notes_survive() {
    // A full data disk is exercised on the Turso file only; for Postgres it is
    // the database server's disk, which this harness does not limit.
    let db = scratch("diskfull");
    let url = format!("turso://{}", db.display());
    let mut acked = BTreeSet::new();
    let mut sent = BTreeSet::new();
    {
        let mut server = Server::start(&url);
        let mut c = Conn::open(&server.addr).unwrap();
        for i in 0..20 {
            let id = format!("pre{i}");
            sent.insert(id.clone());
            assert_eq!(c.ask(&note(&id, i)).unwrap()["ok"], true);
            acked.insert(id);
        }
        server.kill9();
    }
    let limit_kb = std::fs::metadata(&db).map_or(0, |m| m.len() / 1024) + 64;
    let mut limited = Server::start_with_file_limit(&url, limit_kb * 2);
    let mut c = Conn::open(&limited.addr).unwrap();
    let mut failures = 0;
    for i in 0..4000 {
        let id = format!("lim{i}");
        sent.insert(id.clone());
        match c.ask(&note(&id, i)) {
            Ok(r) if r["ok"] == true => {
                acked.insert(id);
            }
            failed => {
                assert!(
                    failed.as_ref().is_ok_and(|r| r["error"].is_string()),
                    "a full disk must give an error reply: {failed:?}"
                );
                failures += 1;
                if failures >= 3 {
                    break;
                }
            }
        }
    }
    limited.kill9();
    assert!(
        failures > 0,
        "the size limit never took effect; the test proved nothing"
    );
    let server = Server::start(&url);
    check_notes(&server.addr, &acked, &sent);
    let mut c = Conn::open(&server.addr).unwrap();
    assert_eq!(
        c.ask(&note("after-full", 9)).unwrap()["ok"],
        true,
        "the store must accept writes again"
    );
}

/// A TCP link between a "machine" and the server that can be cut (all
/// connections closed, new ones refused) or frozen (bytes stop, sockets stay
/// open) to stand in for a network drop.
struct Link {
    addr: String,
    /// The sockets of every connection so far; `None` while the link is cut.
    sockets: Arc<Mutex<Option<Vec<TcpStream>>>>,
    frozen: Arc<AtomicBool>,
}

impl Link {
    fn to(server: &str) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let sockets = Arc::new(Mutex::new(Some(Vec::new())));
        let frozen = Arc::new(AtomicBool::new(false));
        let (target, s, f) = (server.to_owned(), Arc::clone(&sockets), Arc::clone(&frozen));
        std::thread::spawn(move || {
            for inbound in listener.incoming() {
                let Ok(inbound) = inbound else { return };
                let mut sockets = s.lock().unwrap();
                let Some(sockets) = sockets.as_mut() else {
                    continue;
                };
                let Ok(outbound) = TcpStream::connect(&target) else {
                    continue;
                };
                for (from, to) in [(&inbound, &outbound), (&outbound, &inbound)] {
                    let (from, to) = (from.try_clone().unwrap(), to.try_clone().unwrap());
                    let f = Arc::clone(&f);
                    std::thread::spawn(move || pump(from, to, &f));
                }
                sockets.extend([inbound, outbound]);
            }
        });
        Self {
            addr,
            sockets,
            frozen,
        }
    }

    fn cut(&self) {
        for socket in self.sockets.lock().unwrap().take().into_iter().flatten() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    fn heal(&self) {
        *self.sockets.lock().unwrap() = Some(Vec::new());
        self.frozen.store(false, Ordering::Relaxed);
    }
}

/// Passes on what `from` sends, and its end. The reads have no timeout: Windows leaves
/// a connection unusable once a receive on it has timed out.
fn pump(mut from: TcpStream, mut to: TcpStream, frozen: &AtomicBool) {
    use std::io::Read;
    let mut buf = [0u8; 4096];
    while let Ok(n) = from.read(&mut buf) {
        while frozen.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(20));
        }
        if n == 0 || to.write_all(&buf[..n]).is_err() {
            break;
        }
    }
    let _ = to.shutdown(Shutdown::Write);
}

fn short_conn(addr: &str) -> Conn {
    let c = Conn::open(addr).unwrap();
    c.reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(800)))
        .unwrap();
    c
}

/// What the crash test's writer reports when `fault` hits its link.
fn failure_after(name: &str, fault: impl FnOnce(&Link)) -> std::io::Error {
    let server = Server::start(&db_url(name));
    let link = Link::to(&server.addr);
    let c = Conn::open(&link.addr).unwrap();
    let wait = Some(Duration::from_secs(3));
    c.reader.get_ref().set_read_timeout(wait).unwrap();
    let writer = Writer::start(c, "w", &Ids::default(), &Ids::default())
        .next_ack()
        .unwrap();
    fault(&link);
    // One more reply may have been on its way, but not two.
    let after = writer.next_ack().and_then(Writer::next_ack);
    after.err().expect("replies still come after the fault")
}

#[test]
fn the_crash_test_notices_a_reply_that_hangs() {
    let failure = failure_after("hung-reply", |link| {
        link.frozen.store(true, Ordering::Relaxed);
    });
    assert!(timed_out(&failure), "{failure}");
}

#[test]
fn the_crash_test_notices_a_reply_that_is_dropped() {
    let failure = failure_after("dropped-reply", Link::cut);
    assert!(!timed_out(&failure), "{failure}");
}

#[test]
fn a_partition_longer_than_the_lease_lets_another_machine_take_over_and_the_old_holder_learns_it() {
    let server = Server::start(&db_url("partition"));
    let (link_a, link_b) = (Link::to(&server.addr), Link::to(&server.addr));
    let mut a = Conn::open(&link_a.addr).unwrap();
    let mut b = Conn::open(&link_b.addr).unwrap();
    assert_eq!(
        a.ask(&json!({"op":"insert_task","id":"t","title":"x"}))
            .unwrap()["ok"],
        true
    );
    let won = a
        .ask(&json!({"op":"claim_task_leased","id":"t","owner":"machine-a","expected_version":0,"ttl":4}))
        .unwrap();
    assert_eq!(won["claimed"], true, "{won}");

    let mut a_short = short_conn(&link_a.addr);
    // Let the link's threads reach their read, so the freeze is tested against them.
    std::thread::sleep(Duration::from_millis(200));
    link_a.frozen.store(true, Ordering::Relaxed);
    let frozen = a_short.ask(&json!({"op":"get_task","id":"t"}));
    assert!(
        frozen.as_ref().is_err_and(timed_out),
        "a frozen link must time out, not answer: {frozen:?}"
    );
    link_a.cut();

    let early = b
        .ask(&json!({"op":"reclaim_expired","id":"t","owner":"machine-b","version":1,"ttl":60}))
        .unwrap();
    assert_eq!(early["reclaimed"], false, "a live lease cannot be taken");
    std::thread::sleep(Duration::from_millis(4200));
    let took = b
        .ask(&json!({"op":"reclaim_expired","id":"t","owner":"machine-b","version":1,"ttl":60}))
        .unwrap();
    assert_eq!(
        took["reclaimed"], true,
        "the lease ran out during the partition: {took}"
    );

    link_a.heal();
    let mut healed = Conn::open(&link_a.addr).unwrap();
    let renew = healed
        .ask(&json!({"op":"renew_lease","id":"t","owner":"machine-a","version":1,"ttl":60}))
        .unwrap();
    assert_eq!(
        renew["extended"], false,
        "the old holder must be told it lost the task: {renew}"
    );
    let t = healed.ask(&json!({"op":"get_task","id":"t"})).unwrap();
    assert_eq!(t["task"]["owner"], "machine-b");
}

#[test]
fn two_machines_racing_through_separate_links_get_one_winner_per_task() {
    let server = Server::start(&db_url("two-machines"));
    let links = [Link::to(&server.addr), Link::to(&server.addr)];
    let mut setup = Conn::open(&server.addr).unwrap();
    let tasks = 100;
    for t in 0..tasks {
        let r = setup
            .ask(&json!({"op":"insert_task","id":format!("t{t}"),"title":"r"}))
            .unwrap();
        accepted(r);
    }
    let handles: Vec<_> = links
        .iter()
        .enumerate()
        .map(|(m, link)| {
            let addr = link.addr.clone();
            std::thread::spawn(move || {
                let mut c = Conn::open(&addr).unwrap();
                (0..tasks)
                    .filter(|t| {
                        let r = c
                            .ask(&json!({"op":"claim_task_leased","id":format!("t{t}"),
                                "owner":format!("machine-{m}"),"expected_version":0,"ttl":600}))
                            .unwrap();
                        accepted(r)["claimed"] == true
                    })
                    .collect::<BTreeSet<_>>()
            })
        })
        .collect();
    let sets: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert!(sets[0].is_disjoint(&sets[1]), "a task was won twice");
    assert_eq!(
        sets[0].len() + sets[1].len(),
        tasks,
        "every task has a winner"
    );
}

#[test]
fn a_cut_link_fails_the_call_and_a_new_connection_after_the_heal_works() {
    let server = Server::start(&db_url("heal"));
    let link = Link::to(&server.addr);
    let mut c = Conn::open(&link.addr).unwrap();
    assert_eq!(c.ask(&note("n1", 1)).unwrap()["ok"], true);
    link.cut();
    let through_cut = c.ask(&note("n2", 2));
    assert!(
        through_cut.as_ref().is_err_and(|e| !timed_out(e)),
        "a cut link must fail the call: {through_cut:?}"
    );
    link.heal();
    let mut again = Conn::open(&link.addr).unwrap();
    assert_eq!(
        again.ask(&note("n2", 2)).unwrap()["ok"],
        true,
        "retrying the same note id is safe"
    );
    assert_eq!(
        again.ask(&note("n2", 2)).unwrap()["ok"],
        true,
        "a repeated id is a no-op"
    );
    assert_eq!(again.ask(&json!({"op":"count_notes"})).unwrap()["count"], 2);
}

#[test]
fn a_connection_the_server_closes_ends_through_a_link_too() {
    let server = Server::start(&db_url("closed"));
    let link = Link::to(&server.addr);
    let mut c = Conn::open(&link.addr).unwrap();
    // The server answers a line that is not JSON and then closes.
    c.writer.write_all(b"not json\n").unwrap();
    let mut line = String::new();
    c.reader.read_line(&mut line).unwrap();
    assert!(line.contains("bad request"), "{line}");
    line.clear();
    assert_eq!(c.reader.read_line(&mut line).unwrap(), 0, "{line}");
}

/// The URL of the test Postgres, for the tests that make sense only there.
fn postgres() -> Option<String> {
    let base = std::env::var("HARBORMASTER_TEST_PG_URL").ok();
    if base.is_none() {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
    }
    base
}

/// Closes the connection on which the server of the test `name` holds its lock.
fn cut_lock_connection(base: &str, name: &str) {
    let schema = schema_name(name);
    let cut = psql(
        base,
        &format!(
            "SELECT pg_terminate_backend(pid, 5000) FROM pg_locks
             WHERE locktype = 'advisory' AND granted AND classid = 1212240450
             AND objid = '{schema}'::regnamespace::oid"
        ),
    );
    assert_eq!(cut, "t", "one connection must hold the lock");
}

fn exit_code(server: &mut Server) -> Option<i32> {
    for _ in 0..600 {
        if let Some(status) = server.child.try_wait().unwrap() {
            return status.code();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let threads = hang::report(server.child.id());
    panic!("the server did not exit\n{threads}");
}

#[test]
fn a_second_server_on_one_postgres_database_is_refused() {
    if postgres().is_none() {
        return;
    }
    let url = db_url("second-server");
    let first = Server::start(&url);
    assert_refused(&url);

    let mut c = Conn::open(&first.addr).unwrap();
    assert_eq!(c.ask(&note("n", 1)).unwrap()["ok"], true);
}

/// `migrate` takes the same lock before it creates anything, so this holds in either
/// order of `hold` and `migrate` in the server.
#[tokio::test]
async fn a_refused_server_has_not_touched_the_tables() {
    let Some(base) = postgres() else { return };
    let url = db_url("refused-migrate");
    let holder = PgStore::open(&url).await.unwrap();
    holder.hold().await.unwrap();

    assert_refused(&url);

    let schema = schema_name("refused-migrate");
    let tables = format!("SELECT count(*) FROM pg_tables WHERE schemaname = '{schema}'");
    assert_eq!(psql(&base, &tables), "0");
}

/// The number is raised while the server waits for the lock, and the server refuses
/// it: a number read before the lock was had is not the last word. `hold` and
/// `migrate` both read it under the lock, so this does not pin their order.
#[tokio::test]
async fn a_server_that_waited_for_the_lock_reads_the_number_once_it_has_it() {
    let Some(base) = postgres() else { return };
    let url = db_url("late-newer");
    let holder = PgStore::open(&url).await.unwrap();
    holder.hold().await.unwrap();
    holder.migrate().await.unwrap();

    let schema = schema_name("late-newer");
    let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
        .args([&format!("{url}&application_name={schema}"), "127.0.0.1:0"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut waiting = Server {
        child,
        addr: String::new(),
    };
    psql(
        &base,
        &format!(
            "DO $$ BEGIN
               FOR i IN 1..9000 LOOP
                 PERFORM pg_stat_clear_snapshot();
                 IF EXISTS (SELECT 1 FROM pg_stat_activity
                   WHERE application_name = '{schema}'
                   AND query LIKE '%pg_try_advisory_lock%') THEN RETURN; END IF;
                 PERFORM pg_sleep(0.001);
               END LOOP;
               RAISE EXCEPTION 'the server never asked for the lock';
             END $$"
        ),
    );
    psql(
        &base,
        &format!("UPDATE {schema}.schema_version SET version = 99"),
    );
    drop(holder);

    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    assert!(
        line.starts_with("harbormaster: not supported: this database has schema 99;"),
        "{line}"
    );
    assert_eq!(exit_code(&mut waiting), Some(1));
}

/// Starts a server on `url` and expects it to exit because another one has the lock.
fn assert_refused(url: &str) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
        .args([url, "127.0.0.1:0"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut second = Server {
        child,
        addr: String::new(),
    };
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    assert_eq!(
        line.trim(),
        "harbormaster: another harbormaster server is using this database"
    );
    assert_eq!(exit_code(&mut second), Some(1));
}

#[test]
fn a_server_refuses_a_database_with_a_newer_schema() {
    let Some(base) = postgres() else { return };
    let url = db_url("newer-schema");
    drop(Server::start(&url));
    let schema = schema_name("newer-schema");
    psql(
        &base,
        &format!("UPDATE {schema}.schema_version SET version = 99"),
    );

    let out = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
        .args([&url, "127.0.0.1:0"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(
        said.starts_with("harbormaster: not supported: this database has schema 99;"),
        "{said}"
    );
}

#[test]
fn a_server_that_takes_the_lock_back_stops_if_the_database_is_newer() {
    let Some(base) = postgres() else { return };
    let url = db_url("newer-after-cut");
    let mut server = Server::start(&url);
    let mut c = Conn::open(&server.addr).unwrap();
    assert_eq!(c.ask(&note("before", 1)).unwrap()["ok"], true);

    let schema = schema_name("newer-after-cut");
    let cut = psql(
        &base,
        &format!(
            "SELECT pg_terminate_backend(pid, 10000) FROM pg_locks
             WHERE locktype = 'advisory' AND granted AND classid = 1212240450
             AND objid = '{schema}'::regnamespace::oid"
        ),
    );
    assert_eq!(cut, "t", "one connection must hold the lock");
    psql(
        &base,
        &format!("UPDATE {schema}.schema_version SET version = 99"),
    );

    let refused = c.ask(&note("after", 2)).unwrap();
    assert_ne!(refused["ok"], true, "{refused}");
    assert!(
        refused.to_string().contains("this database has schema 99;"),
        "{refused}"
    );
    assert_eq!(exit_code(&mut server), Some(1));
    let stored = format!("SELECT count(*) FROM {schema}.notes");
    assert_eq!(psql(&base, &stored), "1");
}

/// A `psql` that keeps a table locked, so that writes to it wait.
struct TableLock {
    psql: Child,
}

impl TableLock {
    fn take(base: &str, table: &str) -> Self {
        let program = std::env::var("HARBORMASTER_TEST_PSQL").unwrap_or_else(|_| "psql".into());
        let mut psql = Command::new(program)
            .args([base, "-qAt", "-v", "ON_ERROR_STOP=1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("run psql");
        writeln!(
            psql.stdin.as_mut().unwrap(),
            "BEGIN; LOCK TABLE {table}; SELECT 'locked';"
        )
        .unwrap();
        let mut said = String::new();
        BufReader::new(psql.stdout.take().unwrap())
            .read_line(&mut said)
            .unwrap();
        assert_eq!(said.trim(), "locked");
        Self { psql }
    }

    fn release(mut self) {
        writeln!(self.psql.stdin.take().unwrap(), "COMMIT;").unwrap();
        assert!(self.psql.wait().unwrap().success());
    }
}

/// Sends `request` and returns once the server has read it: it arrives together with
/// another request, whose reply is awaited here.
fn send_and_wait_until_read(addr: &str, request: &Value) -> Conn {
    let mut c = Conn::open(addr).unwrap();
    let first = json!({"op":"get_task","id":"none"});
    c.writer
        .write_all(format!("{first}\n{request}\n").as_bytes())
        .unwrap();
    assert!(c.reply().unwrap()["task"].is_null());
    c
}

/// `count` clients that each wait for the reply to one note.
fn waiting_writers(addr: &str, count: u64) -> Vec<Conn> {
    (0..count)
        .map(|i| send_and_wait_until_read(addr, &note(&format!("w{i}"), i)))
        .collect()
}

#[test]
fn every_waiting_client_is_told_when_the_writer_stops() {
    waiting_clients_are_told("last-replies", Server::start);
}

#[test]
fn every_waiting_client_is_told_when_nobody_reads_the_log() {
    waiting_clients_are_told("closed-log", Server::start_without_log);
}

fn waiting_clients_are_told(name: &str, start: fn(&str) -> Server) {
    let Some(base) = postgres() else { return };
    let mut server = start(&db_url(name));
    let schema = schema_name(name);
    let table = TableLock::take(&base, &format!("{schema}.notes"));
    let clients = waiting_writers(&server.addr, 50);

    psql(
        &base,
        &format!("UPDATE {schema}.schema_version SET version = 99"),
    );
    cut_lock_connection(&base, name);

    let replies: Vec<_> = clients.into_iter().map(|mut c| c.reply()).collect();
    let told = |r: &std::io::Result<Value>| r.as_ref().is_ok_and(|r| r["error"].is_string());
    assert!(replies.iter().all(told), "{replies:?}");
    assert_eq!(exit_code(&mut server), Some(1));
    table.release();
    let stored = format!("SELECT count(*) FROM {schema}.notes");
    assert_eq!(psql(&base, &stored), "0");
}

#[cfg(unix)]
fn sigterm(server: &Server) {
    let pid = server.child.id().to_string();
    let sent = Command::new("kill").args(["-TERM", &pid]).status().unwrap();
    assert!(sent.success());
}

/// Returns once the server has begun to stop and takes no more clients.
#[cfg(unix)]
fn wait_until_closed(addr: &str) {
    for _ in 0..3000 {
        if TcpStream::connect(addr).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the server still accepts clients");
}

#[cfg(unix)]
#[test]
fn every_waiting_client_is_answered_when_a_signal_stops_the_server() {
    let Some(base) = postgres() else { return };
    let name = "signal-replies";
    let mut server = Server::start(&db_url(name));
    let schema = schema_name(name);
    let table = TableLock::take(&base, &format!("{schema}.notes"));
    let clients = waiting_writers(&server.addr, 50);

    sigterm(&server);
    wait_until_closed(&server.addr);
    table.release();

    let replies: Vec<_> = clients.into_iter().map(|mut c| c.reply()).collect();
    let stored = |r: &std::io::Result<Value>| r.as_ref().is_ok_and(|r| r["ok"] == true);
    assert!(replies.iter().all(stored), "{replies:?}");
    assert_eq!(exit_code(&mut server), Some(0));
    let count = format!("SELECT count(*) FROM {schema}.notes");
    assert_eq!(psql(&base, &count), "50");
}

/// 20 notes of a million bytes, each body all `w`.
fn insert_big_notes(c: &mut Conn) {
    for i in 0..20 {
        let mut big = note(&format!("n{i}"), i);
        big["body"] = "w".repeat(1_000_000).into();
        assert_eq!(c.ask(&big).unwrap()["ok"], true);
    }
}

/// Returns a client that works, and one that asked for a reply and does not read it. That
/// reply is larger than the socket buffers, so it is still being written when the server
/// gives up on it.
#[cfg(unix)]
fn stuck_client(addr: &str) -> (Conn, Conn) {
    let mut c = Conn::open(addr).unwrap();
    insert_big_notes(&mut c);
    let all = json!({"op":"search_notes","keyword":"w"});
    let stuck = send_and_wait_until_read(addr, &all);
    (c, stuck)
}

#[cfg(unix)]
#[test]
fn a_client_that_does_not_read_cannot_hold_a_stopped_writer_nor_a_signal_hide_it() {
    let Some(base) = postgres() else { return };
    let name = "stuck-client";
    let mut server = Server::start(&db_url(name));
    let schema = schema_name(name);
    let (mut c, stuck) = stuck_client(&server.addr);

    psql(
        &base,
        &format!("UPDATE {schema}.schema_version SET version = 99"),
    );
    cut_lock_connection(&base, name);
    let limit = Duration::from_secs(5);
    let asked = std::time::Instant::now();
    let refused = c.ask(&note("late", 1)).unwrap();
    assert!(refused["error"].is_string(), "{refused}");
    wait_until_closed(&server.addr);
    let closed = asked.elapsed();
    assert!(closed < limit, "still took clients after {closed:?}");
    sigterm(&server);

    assert_eq!(exit_code(&mut server), Some(1));
    let exited = asked.elapsed();
    assert!((limit..limit * 2).contains(&exited), "{exited:?}");
    drop(stuck);
}

/// After 10 seconds the server says that it gives up on the client, and nobody reads that.
#[cfg(unix)]
#[test]
fn a_signal_stops_the_server_cleanly_with_a_stuck_client_when_nobody_reads_the_log() {
    let mut server = Server::start_without_log(&db_url("signal-closed-log"));
    let (_c, stuck) = stuck_client(&server.addr);

    let asked = Instant::now();
    sigterm(&server);

    assert_eq!(exit_code(&mut server), Some(0));
    let exited = asked.elapsed();
    assert!(exited >= Duration::from_secs(10), "{exited:?}");
    drop(stuck);
}

#[test]
fn two_servers_in_two_schemas_of_one_postgres_database_both_run() {
    if postgres().is_none() {
        return;
    }
    let servers = ["schema-a", "schema-b"].map(|name| Server::start(&db_url(name)));
    for server in &servers {
        let mut c = Conn::open(&server.addr).unwrap();
        assert_eq!(c.ask(&note("n", 1)).unwrap()["ok"], true);
        assert_eq!(c.ask(&json!({"op":"count_notes"})).unwrap()["count"], 1);
    }
}

#[test]
fn a_server_whose_lock_connection_is_cut_takes_the_lock_again_and_writes() {
    let Some(base) = postgres() else { return };
    let server = Server::start(&db_url("cut-lock"));
    let mut c = Conn::open(&server.addr).unwrap();
    assert_eq!(c.ask(&note("before", 1)).unwrap()["ok"], true);
    cut_lock_connection(&base, "cut-lock");
    assert_eq!(c.ask(&note("after", 2)).unwrap()["ok"], true);
    // Finds the new lock, or fails.
    cut_lock_connection(&base, "cut-lock");
}

#[test]
fn a_server_that_lost_the_database_to_another_exits_and_writes_nothing() {
    let Some(base) = postgres() else { return };
    let url = db_url("lost-lock");
    let mut first = Server::start(&url);
    cut_lock_connection(&base, "lost-lock");
    let second = Server::start(&url);

    let mut old = Conn::open(&first.addr).unwrap();
    let reply = old.ask(&note("late", 1)).unwrap();
    assert!(
        reply["error"]
            .as_str()
            .is_some_and(|e| e.contains("another harbormaster server")),
        "{reply}"
    );
    assert_eq!(exit_code(&mut first), Some(1));

    let mut c = Conn::open(&second.addr).unwrap();
    assert!(c.ask(&json!({"op":"get_note","id":"late"})).unwrap()["note"].is_null());
    assert_eq!(c.ask(&note("n", 2)).unwrap()["ok"], true);
}

/// Postgres finishes the dead server's statement before it frees the lock, so the
/// new server has to wait for it.
#[test]
fn after_kill_9_in_a_slow_write_a_new_server_starts_within_ten_seconds() {
    let Some(base) = postgres() else { return };
    let url = db_url("kill-slow");
    let mut server = Server::start(&url);
    let schema = schema_name("kill-slow");
    let blocker = {
        let (base, schema) = (base.clone(), schema.clone());
        std::thread::spawn(move || {
            psql(
                &base,
                &format!("BEGIN; LOCK TABLE {schema}.notes; SELECT pg_sleep(4); COMMIT"),
            )
        })
    };
    let waiting_for_table = |granted: bool| {
        let sql = format!(
            "SELECT count(*) FROM pg_locks
             WHERE relation = '{schema}.notes'::regclass AND granted = {granted}"
        );
        while psql(&base, &sql) == "0" {
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    waiting_for_table(true);
    let mut c = Conn::open(&server.addr).unwrap();
    c.writer
        .write_all(format!("{}\n", note("slow", 1)).as_bytes())
        .unwrap();
    waiting_for_table(false);
    server.kill9();

    let killed = Instant::now();
    let server = Server::start(&url);
    let took = killed.elapsed();
    assert!(
        (Duration::from_secs(1)..Duration::from_secs(10)).contains(&took),
        "{took:?}"
    );
    blocker.join().unwrap();
    let mut c = Conn::open(&server.addr).unwrap();
    assert_eq!(c.ask(&note("after", 2)).unwrap()["ok"], true);
}

/// docs/USAGE.md, "Run the server": a scheduled checkpoint that fails is printed and tried
/// again at the next interval, and nothing is lost. It fails while searches overlap without a
/// gap, and the log grows until one succeeds.
#[test]
fn a_failed_checkpoint_is_printed_tried_again_and_loses_nothing() {
    for (option, log_ending) in [("", "db-wal"), ("?mvcc", "db-log")] {
        let path = scratch(&format!("failed-checkpoint-{log_ending}"));
        let url = format!("turso://{}{option}", path.display());
        let log = path.with_extension(log_ending);
        let log_size = || std::fs::metadata(&log).map_or(0, |m| m.len());
        let mut command = Command::new(env!("CARGO_BIN_EXE_harbormaster"));
        command.args([url.as_str(), "127.0.0.1:0"]);
        let (mut server, said) = Server::spawn_with_log(command);
        let failures = lines_with(said, "harbormaster: checkpoint failed:");
        let mut c = Conn::open(&server.addr).unwrap();
        insert_big_notes(&mut c);

        let stop = Arc::new(AtomicBool::new(false));
        let searchers: Vec<_> = (0..6)
            .map(|_| {
                let (addr, stop) = (server.addr.clone(), Arc::clone(&stop));
                std::thread::spawn(move || {
                    let mut c = Conn::open(&addr).unwrap();
                    let absent = json!({"op":"search_notes","keyword":"not in any note"});
                    while !stop.load(Ordering::Relaxed) {
                        accepted(c.ask(&absent).unwrap());
                    }
                })
            })
            .collect();
        // The second one shows that a checkpoint was tried again.
        for _ in 0..2 {
            let failed = failures.recv_timeout(Duration::from_secs(60));
            failed.unwrap_or_else(|e| panic!("{option}: no failed checkpoint was printed: {e}"));
        }
        // A checkpoint can still get through a gap, so the growth has a few tries.
        let mut ids = 100..116;
        let grew = (0..4).any(|_| {
            let before = log_size();
            for i in ids.by_ref().take(4) {
                assert_eq!(c.ask(&note(&format!("n{i}"), i)).unwrap()["ok"], true);
            }
            log_size() > before
        });
        assert!(
            grew,
            "{option}: the log did not grow while checkpoints failed"
        );
        let written = 20 + ids.start - 100;

        stop.store(true, Ordering::Relaxed);
        searchers.into_iter().for_each(|s| s.join().unwrap());
        let emptied = (0..3000).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            log_size() == 0
        });
        assert!(emptied, "{option}: the log stayed at {} bytes", log_size());

        server.kill9();
        let restarted = Server::start(&url);
        let mut c = Conn::open(&restarted.addr).unwrap();
        let count = c.ask(&json!({"op":"count_notes"})).unwrap();
        assert_eq!(count["count"], written, "{option}: {count}");
    }
}

/// SECURITY.md, "Known limits": a peer that may connect can use up the server's resources.
/// The server goes on serving meanwhile, and accepts again afterwards (ADR 0013).
#[cfg(unix)]
#[test]
fn a_server_that_runs_out_of_files_keeps_serving_and_accepts_again() {
    // Few enough that the idle connections below use them up, and enough to start with.
    let command = under_shell_limit("ulimit -n 40", "turso://:memory:");
    let (server, said) = Server::spawn_with_log(command);
    let failures = lines_with(said, "accept failed");
    // Connected first, so accepted first.
    let mut first = Conn::open(&server.addr).unwrap();
    let idle: Vec<_> = (0..48).map(|_| Conn::open(&server.addr).unwrap()).collect();
    // Several, so that a server which gives up after a second failure is caught.
    for _ in 0..3 {
        let failed = failures.recv_timeout(Duration::from_secs(60));
        failed.unwrap_or_else(|e| panic!("no failed accept was printed: {e}"));
    }

    assert_eq!(first.ask(&note("n", 1)).unwrap()["ok"], true);
    drop(idle);
    let mut fresh = Conn::open(&server.addr).unwrap();
    let seen = fresh.ask(&json!({"op":"get_note","id":"n"})).unwrap();
    assert_eq!(seen["note"]["id"], "n", "{seen}");
}
