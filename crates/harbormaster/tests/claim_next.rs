use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crewlog::{Store, connect};
use harbormaster::{Server, WriterQueue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::Barrier;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("hm-claim-next-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Harness {
    _dir: Dir,
    addr: SocketAddr,
    server: JoinHandle<()>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Harness {
    async fn start(tag: &str) -> Self {
        let dir = Dir::new(tag);
        let path = dir.0.join("crew.db");
        let db = connect(&format!("turso://{}", path.display()))
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let queue = WriterQueue::new(Arc::new(db));
        let server = Server::bind("127.0.0.1:0", queue).await.unwrap();
        let addr = server.local_addr();
        assert!(addr.ip().is_loopback());
        let server = tokio::spawn(server.serve());
        Self {
            _dir: dir,
            addr,
            server,
        }
    }
}

struct Client {
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
}

impl Client {
    async fn connect(addr: SocketAddr) -> Self {
        let stream = timeout(Duration::from_secs(10), TcpStream::connect(addr))
            .await
            .expect("connect in time")
            .unwrap();
        let (r, w) = stream.into_split();
        Self {
            reader: BufReader::new(r),
            writer: w,
        }
    }

    async fn ask(&mut self, request: Value) -> Value {
        let line = request.to_string();
        timeout(Duration::from_secs(10), async {
            self.writer.write_all(line.as_bytes()).await.unwrap();
            self.writer.write_all(b"\n").await.unwrap();
            let mut reply = String::new();
            self.reader.read_line(&mut reply).await.unwrap();
            serde_json::from_str(&reply).unwrap()
        })
        .await
        .expect("reply in time")
    }
}

async fn create(client: &mut Client, id: &str, repo: Option<&str>, brief: Option<&str>) {
    let mut request = json!({
        "op": "create_task",
        "id": id,
        "title": "x",
        "created_by": "lead",
    });
    if let Some(repo) = repo {
        request["repo"] = json!(repo);
    }
    if let Some(brief) = brief {
        request["brief"] = json!(brief);
    }
    let reply = client.ask(request).await;
    assert!(reply.get("error").is_none(), "{id}: {reply}");
}

#[tokio::test]
async fn claim_next_task_answers_both_shapes_and_accepts_missing_or_null_fields() {
    let h = Harness::start("wire").await;
    let mut c = Client::connect(h.addr).await;
    create(&mut c, "t1", Some("web"), Some("do it")).await;

    let r = c
        .ask(json!({"op":"claim_next_task","owner":"pc/alice","repo":"web","ttl":900}))
        .await;
    assert_eq!(r["taken_over"], false, "{r}");
    assert_eq!(r["task"]["id"], "t1", "{r}");
    assert_eq!(r["task"]["state"], "claimed", "{r}");
    assert_eq!(r["task"]["owner"], "pc/alice", "{r}");
    assert_eq!(r["task"]["version"], 1, "{r}");
    assert_eq!(r["task"]["brief"], "do it", "{r}");
    let lease = r["task"]["lease_until"].as_i64().unwrap();
    let updated = r["task"]["updated_at"].as_i64().unwrap();
    assert_eq!(lease - updated, 900, "{r}");
    let stored = c.ask(json!({"op":"get_task","id":"t1"})).await;
    assert_eq!(r["task"], stored["task"], "{r}");

    let r = c
        .ask(json!({"op":"claim_next_task","owner":"pc/alice","repo":"web","ttl":900}))
        .await;
    assert_eq!(r, json!({"task": null}));

    // Left out: any repo, and the usual lease.
    create(&mut c, "t2", None, None).await;
    let r = c.ask(json!({"op":"claim_next_task","owner":"ann"})).await;
    assert_eq!(r["task"]["id"], "t2", "{r}");
    assert_eq!(r["taken_over"], false, "{r}");
    assert_eq!(
        r["task"]["lease_until"].as_i64().unwrap() - r["task"]["updated_at"].as_i64().unwrap(),
        900,
        "{r}"
    );

    // Null: any repo, and the usual lease.
    create(&mut c, "t3", Some("other"), None).await;
    let r = c
        .ask(json!({"op":"claim_next_task","owner":"ann","repo":null,"ttl":null}))
        .await;
    assert_eq!(r["task"]["id"], "t3", "{r}");
    assert_eq!(
        r["task"]["lease_until"].as_i64().unwrap() - r["task"]["updated_at"].as_i64().unwrap(),
        900,
        "{r}"
    );

    // A repo filter keeps only that exact repo.
    create(&mut c, "t4", Some("web"), None).await;
    let r = c
        .ask(json!({"op":"claim_next_task","owner":"ann","repo":"nope"}))
        .await;
    assert_eq!(r, json!({"task": null}));
    let r = c
        .ask(json!({"op":"claim_next_task","owner":"ann","repo":"web"}))
        .await;
    assert_eq!(r["task"]["id"], "t4", "{r}");

    // An unknown field is refused, and nothing changes.
    create(&mut c, "t5", Some("web"), None).await;
    let r = c
        .ask(json!({"op":"claim_next_task","owner":"ann","extra":true}))
        .await;
    let text = r["error"].as_str().unwrap();
    assert!(
        text.starts_with("bad request: ") && text.contains("unknown field `extra`"),
        "{r}"
    );
    assert_eq!(r.get("code"), None, "{r}");
    let r = c.ask(json!({"op":"get_task","id":"t5"})).await;
    assert_eq!(r["task"]["state"], "open", "{r}");

    // The brief is in the reply, so there is no `shows_brief` to send.
    for shows_brief in [json!(true), json!(false), Value::Null] {
        let r = c
            .ask(json!({"op":"claim_next_task","owner":"ann","shows_brief":shows_brief}))
            .await;
        let text = r["error"].as_str().unwrap();
        assert!(text.contains("unknown field `shows_brief`"), "{r}");
        let r = c.ask(json!({"op":"get_task","id":"t5"})).await;
        assert_eq!(r["task"]["state"], "open", "{r}");
    }

    // A missing owner is refused, and nothing changes.
    let r = c.ask(json!({"op":"claim_next_task"})).await;
    let text = r["error"].as_str().unwrap();
    assert!(
        text.starts_with("bad request: ") && text.contains("missing field `owner`"),
        "{r}"
    );
    let r = c.ask(json!({"op":"get_task","id":"t5"})).await;
    assert_eq!(r["task"]["state"], "open", "{r}");

    // A negative or too long ttl is refused, and nothing changes.
    for (ttl, says) in [
        (-1, "ttl must not be negative"),
        (28_801, "ttl must be at most"),
    ] {
        let r = c
            .ask(json!({"op":"claim_next_task","owner":"ann","ttl":ttl}))
            .await;
        let text = r["error"].as_str().unwrap();
        assert!(text.contains(says), "{ttl}: {r}");
        let r = c.ask(json!({"op":"get_task","id":"t5"})).await;
        assert_eq!(r["task"]["state"], "open", "{ttl}: {r}");
    }

    // An expired claim is taken over and the reply says so.
    create(&mut c, "t6", Some("over"), None).await;
    let r = c
        .ask(json!({"op":"claim_next_task","owner":"old","repo":"over","ttl":0}))
        .await;
    assert_eq!(r["task"]["id"], "t6", "{r}");
    assert_eq!(r["taken_over"], false, "{r}");
    let r = c
        .ask(json!({"op":"claim_next_task","owner":"new","repo":"over","ttl":900}))
        .await;
    assert_eq!(r["task"]["id"], "t6", "{r}");
    assert_eq!(r["taken_over"], true, "{r}");
    assert_eq!(r["task"]["owner"], "new", "{r}");
    assert_eq!(r["task"]["version"], 2, "{r}");
    assert_eq!(r["task"]["state"], "claimed", "{r}");
    let stored = c.ask(json!({"op":"get_task","id":"t6"})).await;
    assert_eq!(r["task"], stored["task"], "{r}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_connections_ask_at_once_for_a_few_tasks() {
    let h = Harness::start("ten").await;
    let mut seed = Client::connect(h.addr).await;
    for i in 0..8 {
        create(&mut seed, &format!("t{i}"), None, None).await;
    }
    let mut clients = Vec::new();
    for _ in 0..10 {
        clients.push(Client::connect(h.addr).await);
    }
    let start = Arc::new(Barrier::new(clients.len()));
    let mut set = JoinSet::new();
    for (i, mut client) in clients.into_iter().enumerate() {
        let start = Arc::clone(&start);
        set.spawn(async move {
            start.wait().await;
            let owner = format!("w{i}");
            let reply = client
                .ask(json!({"op":"claim_next_task","owner":owner,"ttl":900}))
                .await;
            (owner, reply)
        });
    }
    let results = timeout(Duration::from_secs(30), async {
        let mut out = Vec::new();
        while let Some(r) = set.join_next().await {
            out.push(r.unwrap());
        }
        out
    })
    .await;
    let results = match results {
        Ok(results) => results,
        Err(_) => {
            set.abort_all();
            panic!("the connections did not finish in time");
        }
    };
    let mut ids = std::collections::HashSet::new();
    let mut missed = 0;
    for (owner, reply) in results {
        if reply["task"].is_null() {
            assert_eq!(reply, json!({"task": null}));
            missed += 1;
        } else {
            assert_eq!(reply["taken_over"], false, "{reply}");
            assert_eq!(reply["task"]["state"], "claimed", "{reply}");
            assert_eq!(reply["task"]["owner"], owner, "{reply}");
            assert!(
                ids.insert(reply["task"]["id"].as_str().unwrap().to_owned()),
                "a task was given twice: {reply}"
            );
        }
    }
    assert_eq!(ids.len(), 8);
    assert_eq!(missed, 2);
    drop(seed);
    drop(h);
}
