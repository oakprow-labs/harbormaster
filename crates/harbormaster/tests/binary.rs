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

#[cfg(unix)]
mod shutdown {
    use std::io::Read;

    use crewlog::{Store, connect};
    use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
    use tokio::time::timeout;

    use super::*;

    type Lines = AsyncReader<OwnedReadHalf>;

    struct Running {
        server: Server,
        stderr: BufReader<std::process::ChildStderr>,
        addr: String,
        path: String,
    }

    impl Running {
        fn start(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("harbormaster-{name}-{}.db", std::process::id()));
            let path = path.to_str().unwrap().to_owned();
            let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
                .args([&format!("turso://{path}"), "127.0.0.1:0"])
                .env("HARBORMASTER_CHECKPOINT_SECS", "3600")
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stderr = BufReader::new(child.stderr.take().unwrap());
            let server = Server(child);
            let mut line = String::new();
            stderr.read_line(&mut line).unwrap();
            let addr = line.trim().rsplit(' ').next().unwrap().to_owned();
            Self {
                server,
                stderr,
                addr,
                path,
            }
        }

        async fn connect(&self) -> (Lines, OwnedWriteHalf) {
            let (r, w) = TcpStream::connect(&self.addr).await.unwrap().into_split();
            (AsyncReader::new(r), w)
        }

        fn signal(&self, signal: &str) {
            let sent = Command::new("kill")
                .args([signal, &self.server.0.id().to_string()])
                .status()
                .unwrap();
            assert!(sent.success());
        }

        async fn assert_clean_exit(&mut self) {
            let mut waited = 0;
            let status = loop {
                if let Some(status) = self.server.0.try_wait().unwrap() {
                    break status;
                }
                assert!(waited < 100, "the server did not exit");
                tokio::time::sleep(Duration::from_millis(50)).await;
                waited += 1;
            };
            let mut log = String::new();
            self.stderr.read_to_string(&mut log).unwrap();
            assert_eq!(status.code(), Some(0), "{status}: {log}");
        }

        fn remove(&self) {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", self.path));
            }
        }
    }

    async fn insert(
        reader: &mut Lines,
        writer: &mut OwnedWriteHalf,
        id: &str,
    ) -> Option<serde_json::Value> {
        let req = json!({"op":"insert_note","id":id,"ts":1,"author":"a","kind":"k","body":"w".repeat(300)});
        writer.write_all(format!("{req}\n").as_bytes()).await.ok()?;
        let mut reply = String::new();
        reader.read_line(&mut reply).await.ok()?;
        serde_json::from_str(&reply).ok()
    }

    async fn checkpoints_and_exits_on(signal: &str, name: &str) {
        let mut running = Running::start(name);
        let (mut reader, mut writer) = running.connect().await;
        for i in 0..20 {
            let reply = insert(&mut reader, &mut writer, &format!("n{i}")).await;
            assert_eq!(reply, Some(json!({"ok": true})));
        }
        assert!(wal_size(&running.path) > 0);

        running.signal(signal);

        running.assert_clean_exit().await;
        assert_eq!(wal_size(&running.path), 0);
        let mut rest = String::new();
        let closed = timeout(Duration::from_secs(5), reader.read_line(&mut rest)).await;
        assert_eq!(closed.unwrap().unwrap(), 0);
        running.remove();
    }

    #[tokio::test]
    async fn sigterm_checkpoints_once_and_exits_cleanly() {
        checkpoints_and_exits_on("-TERM", "term").await;
    }

    #[tokio::test]
    async fn sigint_checkpoints_once_and_exits_cleanly() {
        checkpoints_and_exits_on("-INT", "int").await;
    }

    #[tokio::test]
    async fn every_acknowledged_write_survives_a_shutdown_under_load() {
        let mut running = Running::start("load");
        let (acked, mut acks) = tokio::sync::mpsc::unbounded_channel();
        let mut clients = Vec::new();
        for c in 0..16 {
            let (mut reader, mut writer) = running.connect().await;
            let acked = acked.clone();
            clients.push(tokio::spawn(async move {
                for i in 0.. {
                    let id = format!("c{c}-{i}");
                    match insert(&mut reader, &mut writer, &id).await {
                        Some(reply) => assert_eq!(reply, json!({"ok": true})),
                        None => return,
                    }
                    acked.send(id).unwrap();
                }
            }));
        }
        drop(acked);
        let mut ids = Vec::new();
        while ids.len() < 200 {
            ids.push(acks.recv().await.unwrap());
        }

        running.signal("-TERM");

        running.assert_clean_exit().await;
        for client in clients {
            client.await.unwrap();
        }
        while let Some(id) = acks.recv().await {
            ids.push(id);
        }
        assert_eq!(wal_size(&running.path), 0);
        let db = connect(&format!("turso://{}", running.path)).await.unwrap();
        for id in ids {
            assert!(db.get_note(&id).await.unwrap().is_some(), "lost {id}");
        }
        running.remove();
    }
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
