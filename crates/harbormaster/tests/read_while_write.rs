use std::net::SocketAddr;
use std::sync::Arc;

use crewlog::{Store, connect};
use harbormaster::{Server, WriterQueue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const WRITERS: usize = 4;
const NOTES_EACH: usize = 40;
const READERS: usize = 4;

async fn ask(addr: SocketAddr, lines: &[Value]) -> Vec<Value> {
    let (r, mut w) = TcpStream::connect(addr).await.unwrap().into_split();
    let mut r = BufReader::new(r);
    let mut out = Vec::new();
    for req in lines {
        w.write_all(format!("{req}\n").as_bytes()).await.unwrap();
        let mut reply = String::new();
        r.read_line(&mut reply).await.unwrap();
        out.push(serde_json::from_str(&reply).unwrap());
    }
    out
}

fn path(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("hm-rww-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("crew.db").display().to_string()
}

async fn run(url: String) {
    let db = connect(&url).await.unwrap();
    db.migrate().await.unwrap();
    let server = Server::bind("127.0.0.1:0", WriterQueue::new(Arc::new(db)))
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());

    let mut writers = Vec::new();
    for w in 0..WRITERS {
        writers.push(tokio::spawn(async move {
            let reqs: Vec<Value> = (0..NOTES_EACH)
                .map(|i| json!({"op":"insert_note","id":format!("n-{w}-{i}"),"ts":i,"author":"w","kind":"observation","body":format!("note {w} {i} marker")}))
                .collect();
            for reply in ask(addr, &reqs).await {
                assert_eq!(reply["ok"], true, "a write failed while readers ran: {reply}");
            }
        }));
    }
    let mut readers = Vec::new();
    for _ in 0..READERS {
        readers.push(tokio::spawn(async move {
            let mut last = 0;
            for _ in 0..NOTES_EACH {
                let r = ask(
                    addr,
                    &[
                        json!({"op":"count_notes"}),
                        json!({"op":"search_notes","keyword":"marker"}),
                        json!({"op":"get_note","id":"n-0-0"}),
                    ],
                )
                .await;
                let count = r[0]["count"]
                    .as_i64()
                    .unwrap_or_else(|| panic!("count failed: {}", r[0]));
                assert!(
                    count >= last,
                    "the count went backwards: {last} then {count}"
                );
                assert!(count <= (WRITERS * NOTES_EACH) as i64);
                last = count;
                assert!(r[1]["notes"].is_array(), "search failed: {}", r[1]);
                assert!(r[2].get("error").is_none(), "get failed: {}", r[2]);
            }
        }));
    }
    for h in writers.into_iter().chain(readers) {
        h.await.unwrap();
    }
    let done = ask(addr, &[json!({"op":"count_notes"})]).await;
    assert_eq!(done[0]["count"], (WRITERS * NOTES_EACH) as i64);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reads_and_writes_share_the_connection_in_plain_mode() {
    run(format!("turso://{}", path("plain"))).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reads_and_writes_share_the_connection_in_mvcc_mode() {
    run(format!("turso://{}?mvcc", path("mvcc"))).await;
}
