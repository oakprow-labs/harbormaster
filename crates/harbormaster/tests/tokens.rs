//! A server with a list of tokens serves a connection only after its first line has shown
//! one of them. Postgres is tried too if `HARBORMASTER_TEST_PG_URL` is set.

use std::net::SocketAddr;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewlog::{Db, Error, NewTask, Snapshot, Store, connect};
use harbormaster::{Access, Server, Tokens, WriterQueue};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

const PC: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const PC_NEXT: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const HUB: &str = "3333333333333333333333333333333333333333333333333333333333333333";
const WRONG: &str = "4444444444444444444444444444444444444444444444444444444444444444";

fn entry(machine: &str, token: &str) -> String {
    Tokens::entry(machine, token).unwrap()
}

fn list() -> String {
    [entry("pc", PC), entry("pc", PC_NEXT), entry("hub", HUB)].join(",")
}

fn access() -> Access {
    Access::default().with_tokens(Tokens::parse(&list()).unwrap())
}

async fn database() -> Arc<Db> {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    Arc::new(db)
}

async fn serve_with(db: Arc<Db>, access: Access) -> SocketAddr {
    let server = Server::bind_with("127.0.0.1:0", WriterQueue::new(db), access)
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    addr
}

async fn serve() -> (SocketAddr, Arc<Db>) {
    let db = database().await;
    (serve_with(Arc::clone(&db), access()).await, db)
}

struct Client(TcpStream);

impl Client {
    async fn connect(addr: SocketAddr) -> Self {
        Self(TcpStream::connect(addr).await.unwrap())
    }

    async fn send(&mut self, bytes: &[u8]) {
        self.0.write_all(bytes).await.unwrap();
    }

    /// The next line, or `None` once the server has closed.
    async fn line(&mut self) -> Option<String> {
        let mut line = Vec::new();
        loop {
            let byte = timeout(Duration::from_secs(20), self.0.read_u8())
                .await
                .expect("no answer and no close");
            match byte {
                Ok(b'\n') => return Some(String::from_utf8(line).unwrap()),
                Ok(byte) => line.push(byte),
                Err(_) => return None,
            }
        }
    }

    async fn reply(&mut self) -> Value {
        serde_json::from_str(&self.line().await.expect("closed")).unwrap()
    }

    async fn ask(&mut self, req: &Value) -> Value {
        self.send(format!("{req}\n").as_bytes()).await;
        self.reply().await
    }
}

fn hello(token: &str) -> Value {
    json!({"op":"authenticate","token":token})
}

/// The one answer to a connection that has shown no token.
fn refusal() -> Value {
    json!({"code":"unauthorized","error":"this server needs a token: upgrade this program and \
        set HARBORMASTER_TOKEN_FILE to the file that holds its token"})
}

/// The reply to `first`, after which the server must close.
async fn refused(addr: SocketAddr, first: &[u8]) -> Value {
    let mut client = Client::connect(addr).await;
    client.send(first).await;
    let reply = client.reply().await;
    assert_eq!(client.line().await, None, "the connection stayed open");
    reply
}

#[tokio::test]
async fn each_token_of_the_list_names_its_machine_and_is_then_served() {
    let (addr, _db) = serve().await;
    for (token, machine) in [(PC, "pc"), (PC_NEXT, "pc"), (HUB, "hub")] {
        let mut client = Client::connect(addr).await;
        let reply = client.ask(&hello(token)).await;
        assert_eq!(reply, json!({"ok":true,"machine":machine}));
        let reply = client.ask(&json!({"op":"count_notes"})).await;
        assert_eq!(reply, json!({"count":0}));
    }
}

#[tokio::test]
async fn requests_sent_with_the_token_are_answered_in_turn() {
    let (addr, _db) = serve().await;
    let mut client = Client::connect(addr).await;
    let both = format!("{}\r\n{}\n", hello(PC), json!({"op":"count_notes"}));
    client.send(both.as_bytes()).await;
    assert_eq!(client.reply().await, json!({"ok":true,"machine":"pc"}));
    assert_eq!(client.reply().await, json!({"count":0}));
}

#[tokio::test]
async fn anything_else_first_gets_one_answer_and_is_closed() {
    let (addr, db) = serve().await;
    let write = json!({"op":"insert_task","id":"t","title":"x"}).to_string();
    let firsts: Vec<Vec<u8>> = [
        write.clone(),
        json!({"op":"count_notes"}).to_string(),
        json!({"op":"backup"}).to_string(),
        String::new(),
        "GET / HTTP/1.1".into(),
        format!("\"{PC}\""),
        PC.into(),
        hello(WRONG).to_string(),
        hello("").to_string(),
        hello(&PC[..63]).to_string(),
        hello(&format!("{PC} ")).to_string(),
        hello(&entry("pc", PC)).to_string(),
        json!({"op":"authenticate"}).to_string(),
        json!({"op":"authenticate","token":7}).to_string(),
        json!({"op":"authenticate","token":PC,"more":1}).to_string(),
        json!({"op":PC,"token":PC}).to_string(),
        json!(["authenticate", PC]).to_string(),
        format!("{}{}", hello(PC), hello(PC)),
    ]
    .into_iter()
    .map(String::into_bytes)
    .chain([b"\xff\xfe".to_vec()])
    .collect();
    for first in firsts {
        let mut sent = first.clone();
        sent.push(b'\n');
        sent.extend_from_slice(format!("{write}\n").as_bytes());
        let reply = refused(addr, &sent).await;
        assert_eq!(reply, refusal(), "{}", String::from_utf8_lossy(&first));
    }
    assert!(db.get_task("t").await.unwrap().is_none());
}

#[tokio::test]
async fn a_token_without_its_newline_is_refused() {
    let (addr, _db) = serve().await;
    let mut client = Client::connect(addr).await;
    client.send(hello(PC).to_string().as_bytes()).await;
    client.0.shutdown().await.unwrap();
    assert_eq!(client.reply().await, refusal());
}

/// An `authenticate` line of exactly `bytes` bytes, its newline included.
fn padded(bytes: usize) -> Vec<u8> {
    let mut line = hello(PC).to_string().into_bytes();
    line.resize(bytes - 1, b' ');
    line.push(b'\n');
    line
}

#[tokio::test]
async fn the_first_line_may_be_8_kib_with_its_newline_and_not_one_byte_more() {
    let (addr, _db) = serve().await;
    for bytes in [8191, 8192] {
        let mut client = Client::connect(addr).await;
        client.send(&padded(bytes)).await;
        assert_eq!(client.reply().await["machine"], "pc", "{bytes}");
    }
    assert_eq!(refused(addr, &padded(8193)).await, refusal());

    // Without a newline, the answer must not wait for the time limit.
    for bytes in [8192, 8193] {
        let since = Instant::now();
        assert_eq!(
            refused(addr, &vec![b' '; bytes]).await,
            refusal(),
            "{bytes}"
        );
        assert!(since.elapsed() < Duration::from_secs(4), "{bytes}");
    }
}

#[tokio::test]
async fn after_the_token_a_line_may_be_as_long_as_ever() {
    let (addr, db) = serve().await;
    let mut client = Client::connect(addr).await;
    client.ask(&hello(PC)).await;
    let body = "b".repeat(100_000);
    let note = json!({"op":"insert_note","id":"n","ts":1,"author":"pc","kind":"k","body":body});
    assert_eq!(client.ask(&note).await, json!({"ok":true}));
    assert_eq!(db.count_notes().await.unwrap(), 1);
}

#[tokio::test]
async fn a_second_authenticate_changes_nothing() {
    let (addr, _db) = serve().await;
    let mut client = Client::connect(addr).await;
    client.ask(&hello(PC)).await;
    for token in [PC, HUB, WRONG] {
        let reply = client.ask(&hello(token)).await;
        let error = "bad request: this connection has already authenticated";
        assert_eq!(reply, json!({"error": error}));
    }
    assert_eq!(client.ask(&json!({"op":"count_notes"})).await["count"], 0);
}

/// Five seconds in all, so neither silence nor one byte at a time holds a connection.
#[tokio::test]
async fn a_client_that_is_silent_or_slow_is_closed_after_5_seconds() {
    let (addr, _db) = serve().await;
    let silent = async {
        let since = Instant::now();
        assert_eq!(refused(addr, b"").await, refusal());
        since.elapsed()
    };
    let slow = async {
        let since = Instant::now();
        let (mut read, mut write) = TcpStream::connect(addr).await.unwrap().into_split();
        let trickle = async {
            for byte in padded(200) {
                if write.write_all(&[byte]).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            std::future::pending::<()>().await;
        };
        let mut said = String::new();
        tokio::select! {
            () = trickle => {}
            _ = timeout(Duration::from_secs(15), read.read_to_string(&mut said)) => {}
        }
        assert_eq!(serde_json::from_str::<Value>(&said).unwrap(), refusal());
        since.elapsed()
    };
    let (silent, slow) = tokio::join!(silent, slow);
    for took in [silent, slow] {
        assert!(took >= Duration::from_millis(4900), "{took:?}");
        assert!(took < Duration::from_secs(9), "{took:?}");
    }
}

#[tokio::test]
async fn many_silent_clients_do_not_keep_out_a_good_one() {
    let (addr, db) = serve().await;
    let mut waiting = Vec::new();
    for i in 0..100 {
        let mut client = Client::connect(addr).await;
        if i % 3 == 1 {
            client.send(b"{\"op\":").await;
        }
        waiting.push(client);
    }
    let since = Instant::now();
    let mut good = Client::connect(addr).await;
    assert_eq!(good.ask(&hello(HUB)).await["machine"], "hub");
    let task = json!({"op":"insert_task","id":"t","title":"x"});
    assert_eq!(good.ask(&task).await, json!({"ok":true}));
    assert!(since.elapsed() < Duration::from_secs(4), "it had to wait");
    assert!(db.get_task("t").await.unwrap().is_some());
    for mut client in waiting {
        assert_eq!(client.reply().await, refusal());
        assert_eq!(client.line().await, None);
    }
}

#[tokio::test]
async fn a_stopped_server_does_not_wait_for_a_token() {
    let db = database().await;
    let server = Server::bind_with("127.0.0.1:0", WriterQueue::new(db), access())
        .await
        .unwrap();
    let addr = server.local_addr();
    let serving = tokio::spawn(server.serve());
    let mut client = Client::connect(addr).await;
    let mut other = Client::connect(addr).await;
    other.ask(&hello(PC)).await;
    serving.abort();
    let since = Instant::now();
    assert_eq!(client.line().await, None);
    assert!(since.elapsed() < Duration::from_secs(4));
}

#[tokio::test]
async fn a_server_without_a_list_answers_that_it_knows_no_machine() {
    let addr = serve_with(database().await, Access::default()).await;
    let mut client = Client::connect(addr).await;
    for req in [
        hello(PC),
        hello(""),
        json!({"op":"authenticate"}),
        json!({"op":"authenticate","token":7}),
    ] {
        let reply = client.ask(&req).await;
        assert_eq!(reply, json!({"ok":true,"machine":null}), "{req}");
    }
    assert_eq!(client.ask(&json!({"op":"count_notes"})).await["count"], 0);
}

#[test]
fn the_entry_of_a_machine_is_its_name_and_the_sha_256_of_the_token() {
    let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(entry("pc", "abc"), format!("pc={abc}"));
    for list in [
        format!("pc={abc}"),
        format!("pc={}", abc.to_uppercase()),
        format!(" pc={abc} , hub={}\n", abc.replace('b', "c")),
    ] {
        assert!(Tokens::parse(&list).is_ok(), "{list:?}");
    }
}

#[test]
fn an_empty_or_broken_list_is_refused_without_repeating_it() {
    let good = entry("pc", PC);
    let hash = &good["pc=".len()..];
    let token_of = |machine: &str| format!("{machine}={hash}");
    let mut bad: Vec<String> = ["", " ", ",", "pc", "pc=", "=", "pc=abc"]
        .map(String::from)
        .to_vec();
    bad.extend([
        format!("={hash}"),
        hash.to_owned(),
        format!("{hash}=pc"),
        format!("pc={}", &hash[1..]),
        format!("pc={hash}0"),
        format!("pc={}g", &hash[1..]),
        format!("pc=+{}", &hash[1..]),
        format!("pc={}é", &hash[2..]),
        format!("pc = {hash}"),
        format!("{good},"),
        format!("{good},,{}", entry("hub", HUB)),
        format!("{good} {}", entry("hub", HUB)),
        format!("{good};{}", entry("hub", HUB)),
        format!("{good},{good}"),
        format!("{good},{}", token_of("hub")),
        format!("{good},{},{}", entry("pc", PC_NEXT), entry("pc", HUB)),
        token_of("a/b"),
        token_of("pc/"),
        token_of("p c"),
        token_of("p\u{7}c"),
        token_of("harbormaster"),
        token_of("person"),
        token_of("harbormaster-waker"),
    ]);
    for list in bad {
        let Err(Error::Config(said)) = Tokens::parse(&list) else {
            panic!("{list:?} was taken");
        };
        assert!(!said.contains(&hash[8..24]), "{said}");
        assert!(!said.contains("harbormaster-waker"), "{said}");
    }
    for machine in ["", "a/b", "a=b", "a,b", "a b", "person"] {
        assert!(Tokens::entry(machine, PC).is_err(), "{machine:?}");
    }
}

#[test]
fn the_empty_token_has_no_entry_and_no_place_in_a_list() {
    let e = Tokens::entry("pc", "").unwrap_err();
    assert!(e.to_string().contains("empty"), "{e}");

    // The SHA-256 of nothing, as a hash of an empty file would give it.
    let nothing = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    for hash in [nothing.to_owned(), nothing.to_uppercase()] {
        let list = format!("{},hub={hash}", entry("pc", PC));
        let said = Tokens::parse(&list).unwrap_err().to_string();
        assert!(said.contains("entry 2") && said.contains("empty"), "{said}");
        assert!(!said.contains(&hash[..8]), "{said}");
    }
}

#[test]
fn neither_the_list_nor_who_is_served_prints_a_hash() {
    let tokens = Tokens::parse(&list()).unwrap();
    let hash = entry("pc", PC)["pc=".len()..].to_owned();
    // The same bytes as a derived `Debug` would print them.
    let bytes: Vec<String> = (0..4)
        .map(|i| u8::from_str_radix(&hash[2 * i..2 * i + 2], 16).unwrap())
        .map(|byte| byte.to_string())
        .collect();
    for said in [format!("{tokens:?}"), format!("{:?}", access())] {
        assert!(!said.contains(&hash[..8]), "{said}");
        assert!(!said.replace(' ', "").contains(&bytes.join(",")), "{said}");
        assert!(said.contains("hub"), "{said}");
    }
}

#[tokio::test]
async fn a_mesh_address_needs_a_list_of_tokens_as_well_as_of_peers() {
    let peers = Access::default().allow("10.0.0.0/8").unwrap();
    let queue = WriterQueue::new(database().await);
    let e = Server::bind_with("10.255.255.254:0", queue.clone(), peers.clone())
        .await
        .map(|_| ())
        .unwrap_err();
    let Error::Config(said) = e else {
        panic!("{e:?}");
    };
    assert!(said.contains("HARBORMASTER_TOKENS"), "{said}");

    let both = peers.with_tokens(Tokens::parse(&list()).unwrap());
    let bound = Server::bind_with("10.255.255.254:0", queue.clone(), both).await;
    assert!(!matches!(bound, Err(Error::Config(_))));

    let alone = access();
    let e = Server::bind_with("10.255.255.254:0", queue.clone(), alone)
        .await
        .map(|_| ())
        .unwrap_err();
    assert!(e.to_string().contains("name the peers"), "{e}");

    let loopback = Access::default().allow("127.0.0.0/8").unwrap();
    assert!(
        Server::bind_with("127.0.0.1:0", queue, loopback)
            .await
            .is_ok()
    );
}

static NEXT: AtomicU32 = AtomicU32::new(0);

fn psql(base: &str, sql: &str) {
    let psql = std::env::var("HARBORMASTER_TEST_PSQL").unwrap_or_else(|_| "psql".into());
    let out = Command::new(psql)
        .args([base, "-qAt", "-v", "ON_ERROR_STOP=1", "-c", sql])
        .output()
        .expect("run psql");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "psql: {said}");
}

#[tokio::test]
async fn on_postgres_a_caller_without_a_token_changes_nothing() {
    let Ok(base) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        return;
    };
    let schema = format!(
        "hm_token_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    );
    psql(&base, &format!("CREATE SCHEMA {schema}"));
    let sep = if base.contains('?') { '&' } else { '?' };
    let url = format!("{base}{sep}options=-csearch_path%3D{schema}");
    let db = connect(&url).await.unwrap();
    db.migrate().await.unwrap();
    let db = Arc::new(db);
    let addr = serve_with(Arc::clone(&db), access()).await;
    let write = json!({"op":"insert_task","id":"t","title":"x"});
    let before = db.snapshot().await.unwrap();
    assert_eq!(
        refused(addr, format!("{write}\n").as_bytes()).await,
        refusal()
    );
    let both = format!("{}\n{write}\n", hello(WRONG));
    assert_eq!(refused(addr, both.as_bytes()).await, refusal());
    assert_eq!(db.snapshot().await.unwrap(), before);
    let mut client = Client::connect(addr).await;
    assert_eq!(client.ask(&hello(PC)).await["machine"], "pc");
    let claim = json!({"op":"claim_task","id":"t","owner":"hub/a","expected_version":0});
    assert_eq!(client.ask(&claim).await["code"], "wrong_machine");
    assert_eq!(db.snapshot().await.unwrap(), before);
    assert_eq!(client.ask(&write).await, json!({"ok":true}));
    psql(&base, &format!("DROP SCHEMA {schema} CASCADE"));
}

/// Each request of the server, with every name in it written as `pc/a`, and the fields that
/// may hold only a name of the token's machine.
fn requests() -> Vec<(Value, &'static [&'static str])> {
    let note = |more: Value| {
        let mut req = json!({"id":"n","ts":1,"author":"pc/a","kind":"k","body":"b"});
        let fields = more.as_object().unwrap().clone();
        req.as_object_mut().unwrap().extend(fields);
        req
    };
    let held = |op: &str| json!({"op":op,"id":"held","owner":"pc/a","version":1});
    let mut renew = held("renew_lease");
    renew["ttl"] = 900.into();
    let mut finish = held("finish_task");
    finish["outcome"] = "done".into();
    vec![
        (hello(PC), &[]),
        (note(json!({"op":"insert_note"})), &["author"]),
        (
            note(json!({"op":"insert_note_fenced","task":"held","owner":"pc/a","version":1})),
            &["author", "owner"],
        ),
        (
            note(json!({"op":"insert_note_on_task","task":"open"})),
            &["author"],
        ),
        (json!({"op":"list_notes","task":"open"}), &[]),
        (json!({"op":"get_note","id":"n"}), &[]),
        (json!({"op":"count_notes"}), &[]),
        (json!({"op":"search_notes","keyword":"b"}), &[]),
        (json!({"op":"search_notes_pattern","pattern":"b"}), &[]),
        (json!({"op":"insert_task","id":"new","title":"x"}), &[]),
        (
            json!({"op":"create_task","id":"made","title":"x","created_by":"pc/a",
                "assignee":"hub/a"}),
            &["created_by"],
        ),
        (json!({"op":"get_task","id":"open"}), &[]),
        (
            json!({"op":"claim_task","id":"open","owner":"pc/a","expected_version":0}),
            &["owner"],
        ),
        (
            json!({"op":"claim_task_leased","id":"open","owner":"pc/a","expected_version":0}),
            &["owner"],
        ),
        (renew, &["owner"]),
        (
            json!({"op":"reclaim_expired","id":"over","owner":"pc/a","version":1,"ttl":900}),
            &["owner"],
        ),
        (json!({"op":"list_tasks","state":"open"}), &[]),
        (finish, &["owner"]),
        (held("release_task"), &["owner"]),
        (
            json!({"op":"assign_task","id":"open","assignee":"hub/a","expected_version":0}),
            &[],
        ),
        (
            json!({"op":"remove_blocker","id":"waits","blocker":"open"}),
            &[],
        ),
        (
            json!({"op":"cancel_task","id":"open","expected_version":0}),
            &[],
        ),
        (
            json!({"op":"reopen_task","id":"open","expected_version":0}),
            &[],
        ),
        (json!({"op":"set_repo_limit","repo":"web","limit":1}), &[]),
        (json!({"op":"list_repos"}), &[]),
        (json!({"op":"backup"}), &[]),
    ]
}

/// The names our own commands write that `field` takes from every machine.
fn own_commands(field: &str) -> &'static [&'static str] {
    match field {
        "created_by" => &["harbormaster", "harbormaster-waker"],
        "author" => &["harbormaster"],
        _ => &[],
    }
}

/// A board with a task to claim, one that `pc/a` holds, one whose claim has run out and one
/// that waits.
async fn board() -> (SocketAddr, Arc<Db>) {
    let (addr, db) = serve().await;
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = i64::try_from(since.as_secs()).unwrap();
    for id in ["open", "held", "over"] {
        db.insert_task(id, "x", now).await.unwrap();
    }
    for (id, at) in [("held", now), ("over", 0)] {
        assert!(db.claim_task_leased(id, "pc/a", 0, at, 900).await.unwrap());
    }
    let mut waits = NewTask::new("waits", "x", "pc/a");
    waits.blocked_by = vec!["open".into()];
    db.create_task(&waits, now).await.unwrap();
    (addr, db)
}

/// The first line of the reply to `req` on a new connection with `token`.
async fn ask_as(addr: SocketAddr, token: &str, req: &Value) -> Value {
    let mut client = Client::connect(addr).await;
    client.ask(&hello(token)).await;
    client.ask(req).await
}

fn wrong_machine(machine: &str, field: &str) -> Value {
    json!({"code":"wrong_machine","error":format!(
        "this token is for the machine {machine}: write `{field}` as {machine}, or as \
         {machine}/ and a session, for example {machine}/alice"
    )})
}

/// A new request fails here until it is in the table, with the fields it writes.
#[tokio::test]
async fn every_request_of_the_server_is_in_the_table() {
    let (addr, _db) = serve().await;
    let reply = ask_as(addr, PC, &json!({"op":"no_such"})).await;
    let said = reply["error"].as_str().unwrap();
    let mut known: Vec<&str> = said.split('`').skip(1).step_by(2).skip(1).collect();
    let table = requests();
    let mut listed: Vec<&str> = table
        .iter()
        .map(|(r, _)| r["op"].as_str().unwrap())
        .collect();
    known.sort_unstable();
    listed.sort_unstable();
    assert_eq!(listed, known);
    for (req, fields) in &table {
        for field in ["author", "created_by", "owner"] {
            assert_eq!(req.get(field).is_some(), fields.contains(&field), "{req}");
        }
    }
}

#[tokio::test]
async fn a_token_writes_under_no_name_but_its_machines() {
    let (addr, db) = board().await;
    let before: Snapshot = db.snapshot().await.unwrap();
    let others = [
        "",
        "p",
        "pc2",
        "pc2/a",
        "PC",
        "PC/a",
        " pc",
        "pc ",
        "pc\\a",
        "/pc",
        "hub",
        "hub/pc",
        "alice",
        "harbormaster",
        "harbormaster/a",
        "person",
        "person/a",
        "harbormaster-waker",
        "harbormaster-waker/a",
    ];
    for (req, fields) in requests() {
        for field in fields {
            for name in others {
                if own_commands(field).contains(&name) {
                    continue;
                }
                let mut req = req.clone();
                req[*field] = name.into();
                let reply = ask_as(addr, PC, &req).await;
                assert_eq!(reply, wrong_machine("pc", field), "{req}");
            }
        }
    }
    assert_eq!(db.snapshot().await.unwrap(), before);
}

/// `true` if the server took the request as it is written and did not refuse a name.
fn name_taken(reply: &Value) -> bool {
    let unread = reply["error"]
        .as_str()
        .is_some_and(|e| e.starts_with("bad request") && !e.ends_with("already authenticated"));
    reply["code"] != "wrong_machine" && !unread
}

#[tokio::test]
async fn the_machines_name_and_its_sessions_are_taken() {
    let (addr, _db) = board().await;
    for (req, fields) in requests() {
        for field in fields {
            let names = ["pc", "pc/", "pc/a", "pc/a/b"];
            for name in names.iter().chain(own_commands(field)) {
                let mut req = req.clone();
                req[*field] = (*name).into();
                let reply = ask_as(addr, PC, &req).await;
                assert!(name_taken(&reply), "{req}: {reply}");
            }
        }
    }
}

/// An assignee is not bound, and a request with no name in it is any machine's.
#[tokio::test]
async fn requests_that_write_no_name_are_served_as_before() {
    let (addr, _db) = board().await;
    for (req, fields) in requests() {
        if fields.is_empty() {
            let reply = ask_as(addr, HUB, &req).await;
            assert!(name_taken(&reply), "{req}: {reply}");
        }
    }
}

#[tokio::test]
async fn a_machine_cannot_act_on_a_claim_of_another() {
    let (addr, db) = board().await;
    let before = db.snapshot().await.unwrap();
    for (req, fields) in requests() {
        if fields == ["owner"] {
            let reply = ask_as(addr, HUB, &req).await;
            assert_eq!(reply, wrong_machine("hub", "owner"), "{req}");
        }
    }
    assert_eq!(db.snapshot().await.unwrap(), before);
}

#[tokio::test]
async fn a_machine_claims_notes_and_finishes_under_its_own_name() {
    let (addr, db) = board().await;
    let mut client = Client::connect(addr).await;
    client.ask(&hello(HUB)).await;
    let claim = json!({"op":"claim_task","id":"open","owner":"hub/b","expected_version":0});
    assert_eq!(client.ask(&claim).await["claimed"], true);
    let note = json!({"op":"insert_note_fenced","id":"n","ts":1,"author":"hub","kind":"k",
        "body":"b","task":"open","owner":"hub/b","version":1});
    assert_eq!(client.ask(&note).await, json!({"written":true}));
    let finish = json!({"op":"finish_task","id":"open","owner":"hub/b","version":1,
        "outcome":"done"});
    assert_eq!(client.ask(&finish).await, json!({"finished":true}));
    assert_eq!(db.count_notes().await.unwrap(), 1);
}

#[tokio::test]
async fn without_a_list_any_name_is_written() {
    let db = database().await;
    let addr = serve_with(Arc::clone(&db), Access::default()).await;
    let mut client = Client::connect(addr).await;
    let task = json!({"op":"create_task","id":"t","title":"x","created_by":"alice"});
    assert_eq!(client.ask(&task).await["created"], true);
    let claim = json!({"op":"claim_task","id":"t","owner":"person","expected_version":0});
    assert_eq!(client.ask(&claim).await["claimed"], true);
}

/// Each connection in the block under "On the wire" of docs/USAGE.md, sent to a server with a
/// list. `TOKEN` stands for the token of `pc`, and an empty line ends a connection.
#[tokio::test]
async fn a_server_with_a_list_answers_as_usage_md_shows() {
    let usage = include_str!("../../../docs/USAGE.md");
    let (_, section) = usage.split_once("\n### On the wire\n").unwrap();
    let (_, rest) = section.split_once("```\n").unwrap();
    let (block, _) = rest.split_once("```").unwrap();
    let (addr, _db) = serve().await;
    let mut codes = Vec::new();
    for connection in block.trim_end().split("\n\n") {
        let mut client = Client::connect(addr).await;
        for line in connection.lines() {
            let (request, shown) = line.split_once("->").unwrap();
            let request = request.trim().replace("TOKEN", PC);
            let reply = client.ask(&serde_json::from_str(&request).unwrap()).await;
            let shown: Value = serde_json::from_str(shown.trim()).unwrap();
            assert_eq!(reply, shown, "{line}");
            codes.extend(reply["code"].as_str().map(str::to_owned));
        }
    }
    assert_eq!(codes, ["unauthorized", "wrong_machine"]);
    for code in codes {
        let row = format!("\n| `{code}` |");
        assert!(
            usage.contains(&row),
            "no row for {code} in the table of all codes"
        );
    }
}
