use std::sync::Arc;

use crewlog::{Store, connect};
use harbormaster::{Server, WriterQueue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

struct Client {
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
}

impl Client {
    async fn connect(addr: std::net::SocketAddr) -> Self {
        let (r, w) = TcpStream::connect(addr).await.unwrap().into_split();
        Self {
            reader: BufReader::new(r),
            writer: w,
        }
    }

    async fn raw(&mut self, line: &str) -> Value {
        self.writer.write_all(line.as_bytes()).await.unwrap();
        self.writer.write_all(b"\n").await.unwrap();
        let mut reply = String::new();
        self.reader.read_line(&mut reply).await.unwrap();
        serde_json::from_str(&reply).unwrap()
    }

    async fn ask(&mut self, req: Value) -> Value {
        self.raw(&req.to_string()).await
    }
}

async fn start() -> Client {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    let server = Server::bind("127.0.0.1:0", WriterQueue::new(Arc::new(db)))
        .await
        .unwrap();
    let addr = server.local_addr();
    assert!(addr.ip().is_loopback());
    tokio::spawn(server.serve());
    Client::connect(addr).await
}

#[tokio::test]
async fn notes_can_be_inserted_fetched_counted_and_searched() {
    let mut c = start().await;
    let r = c
        .ask(json!({"op":"insert_note","id":"n1","ts":5,"author":"a","kind":"decision","body":"use plain WAL"}))
        .await;
    assert_eq!(r["ok"], true);
    let r = c.ask(json!({"op":"get_note","id":"n1"})).await;
    assert_eq!(r["note"]["body"], "use plain WAL");
    assert_eq!(
        c.ask(json!({"op":"get_note","id":"zz"})).await["note"],
        Value::Null
    );
    assert_eq!(c.ask(json!({"op":"count_notes"})).await["count"], 1);
    let r = c.ask(json!({"op":"search_notes","keyword":"WAL"})).await;
    assert_eq!(r["notes"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn tasks_can_be_added_and_claimed_once() {
    let mut c = start().await;
    assert_eq!(
        c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
            .await["ok"],
        true
    );
    let first = c
        .ask(json!({"op":"claim_task","id":"t1","owner":"w1","expected_version":0}))
        .await;
    let second = c
        .ask(json!({"op":"claim_task","id":"t1","owner":"w2","expected_version":0}))
        .await;
    assert_eq!(
        (first["claimed"].clone(), second["claimed"].clone()),
        (json!(true), json!(false))
    );
    let t = c.ask(json!({"op":"get_task","id":"t1"})).await;
    assert_eq!(
        (t["task"]["owner"].clone(), t["task"]["version"].clone()),
        (json!("w1"), json!(1))
    );
}

#[tokio::test]
async fn bad_input_gets_an_error_and_the_connection_stays_usable() {
    let mut c = start().await;
    assert!(c.raw("not json").await["error"].is_string());
    assert!(c.ask(json!({"op":"nope"})).await["error"].is_string());
    assert!(c.ask(json!({"op":"get_note"})).await["error"].is_string());
    assert_eq!(c.ask(json!({"op":"count_notes"})).await["count"], 0);
}

#[tokio::test]
async fn keyword_search_is_literal_and_pattern_search_uses_wildcards() {
    let mut c = start().await;
    for (id, body) in [("n1", "50% off"), ("n2", "50 items"), ("n3", "deploy api")] {
        c.ask(json!({"op":"insert_note","id":id,"ts":1,"author":"a","kind":"k","body":body}))
            .await;
    }
    let literal = c.ask(json!({"op":"search_notes","keyword":"50%"})).await;
    assert_eq!(literal["notes"].as_array().unwrap().len(), 1);
    let pattern = c
        .ask(json!({"op":"search_notes_pattern","pattern":"50%"}))
        .await;
    assert_eq!(pattern["notes"].as_array().unwrap().len(), 2);
    let none = c
        .ask(json!({"op":"search_notes_pattern","pattern":"deploy"}))
        .await;
    assert_eq!(none["notes"].as_array().unwrap().len(), 0);
    assert!(c.ask(json!({"op":"search_notes_pattern"})).await["error"].is_string());
}
