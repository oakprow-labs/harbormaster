use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as AsyncReader};
use tokio::net::TcpStream;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wal_size(db: &str) -> u64 {
    std::fs::metadata(format!("{db}-wal"))
        .map(|m| m.len())
        .unwrap_or(0)
}

#[tokio::test]
async fn the_server_checkpoints_its_turso_wal_on_a_schedule() {
    let path = std::env::temp_dir().join(format!("harbormaster-bin-{}.db", std::process::id()));
    let p = path.to_str().unwrap().to_owned();
    let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
        .args([&format!("turso://{p}"), "127.0.0.1:0"])
        .env("HARBORMASTER_CHECKPOINT_SECS", "1")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let _guard = Server(child);
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    let addr = line.trim().rsplit(' ').next().unwrap().to_owned();

    let (r, mut w) = TcpStream::connect(&addr).await.unwrap().into_split();
    let mut reader = AsyncReader::new(r);
    for i in 0..300 {
        let req = json!({"op":"insert_note","id":format!("n{i}"),"ts":i,"author":"a","kind":"k","body":"w".repeat(300)});
        w.write_all(format!("{req}\n").as_bytes()).await.unwrap();
        let mut reply = String::new();
        reader.read_line(&mut reply).await.unwrap();
    }
    let mut waited = 0;
    while wal_size(&p) != 0 && waited < 100 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        waited += 1;
    }
    assert_eq!(wal_size(&p), 0, "the server should have emptied the WAL");
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{p}{suffix}"));
    }
    let _ = std::fs::remove_file(std::path::Path::new(&p).with_extension("db-log"));
}
