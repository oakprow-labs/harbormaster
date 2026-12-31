//! Lessons at claim are live only while the approval file has the lesson id and a hash of
//! its text (ADR 0194).

use std::net::SocketAddr;
use std::sync::Arc;

use crewlog::{Db, Failure, Lesson, NewTask, Store, connect};
use harbormaster::{Server, WriterQueue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

async fn serve(db: Arc<Db>, lessons: &std::path::Path) -> SocketAddr {
    let server = Server::bind("127.0.0.1:0", WriterQueue::new(db))
        .await
        .unwrap()
        .with_lessons_file(Some(lessons.to_owned()));
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    addr
}

async fn ask(addr: SocketAddr, request: Value) -> Value {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (r, mut w) = stream.into_split();
    w.write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await.unwrap();
    serde_json::from_str(&line).unwrap()
}

fn approval_file(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "harbormaster-lessons-{name}-{}.txt",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    path
}

/// SHA-256 from `sha256sum`:
/// "check it" fbd159b6b66184bf011eab37fd92eb76499a55c0f59a70b19835a3eae433d02c
/// "second"   16367aacb67a4a017c8da8ab95682ccb390863780f7114dda0a0e0c55644c7c4
/// "third"    b1e99324505bd32da0e1f85dcf5e19a09db0481e8a15f62c41eb320304a8e927
/// "edited"   1fb9f4097256db2d7b1e13aff79cee44339891a31c556b9cf6093885773b3618
#[tokio::test(flavor = "multi_thread")]
async fn only_approved_unedited_lessons_are_live_and_each_showing_is_counted() {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    let db = Arc::new(db);
    let mut task = NewTask::new("t1", "x", "lead");
    task.repo = Some("web".into());
    db.create_task(&task, 1).await.unwrap();
    db.insert_failure(&Failure::new("f1", "t1", 1, "failed", "pc/a", 2, "broke"))
        .await
        .unwrap();
    for (id, repo, text) in [
        ("l1", "web", "check it"),
        ("l2", "web", "second"),
        ("l3", "web", "third"),
        ("l4", "web", "original"),
        ("l5", "api", "check it"),
        ("l6", "web", "check it"),
    ] {
        let lesson = Lesson::new(id, "f1", repo, vec!["src/a.rs".into()], text);
        db.insert_lesson(&lesson).await.unwrap();
    }

    let path = approval_file("live");
    // l4 was approved for "edited", not its stored "original"; l5 is another repo;
    // l6 is not in the file at all.
    std::fs::write(
        &path,
        "l1 fbd159b6b66184bf011eab37fd92eb76499a55c0f59a70b19835a3eae433d02c\n\
         l2 16367aacb67a4a017c8da8ab95682ccb390863780f7114dda0a0e0c55644c7c4\n\
         l3 b1e99324505bd32da0e1f85dcf5e19a09db0481e8a15f62c41eb320304a8e927\n\
         l4 1fb9f4097256db2d7b1e13aff79cee44339891a31c556b9cf6093885773b3618\n\
         l5 fbd159b6b66184bf011eab37fd92eb76499a55c0f59a70b19835a3eae433d02c\n",
    )
    .unwrap();
    let addr = serve(Arc::clone(&db), &path).await;

    let request = json!({"op":"list_live_lessons","repo":"web","paths":["src/a.rs"],"limit":3});
    let reply = ask(addr, request.clone()).await;
    let ids: Vec<&str> = reply["lessons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["l1", "l2", "l3"], "{reply}");
    for id in ["l1", "l2", "l3"] {
        assert_eq!(
            db.get_lesson(id).await.unwrap().unwrap().times_shown,
            1,
            "{id}"
        );
    }
    for id in ["l4", "l5", "l6"] {
        assert_eq!(
            db.get_lesson(id).await.unwrap().unwrap().times_shown,
            0,
            "{id}"
        );
    }

    // A second showing counts again, and removing l1's line retires it.
    std::fs::write(
        &path,
        "l2 16367aacb67a4a017c8da8ab95682ccb390863780f7114dda0a0e0c55644c7c4\n\
         l3 b1e99324505bd32da0e1f85dcf5e19a09db0481e8a15f62c41eb320304a8e927\n\
         l4 1fb9f4097256db2d7b1e13aff79cee44339891a31c556b9cf6093885773b3618\n",
    )
    .unwrap();
    let reply = ask(addr, request).await;
    let ids: Vec<&str> = reply["lessons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["l2", "l3"], "{reply}");
    assert_eq!(db.get_lesson("l1").await.unwrap().unwrap().times_shown, 1);
    assert_eq!(db.get_lesson("l2").await.unwrap().unwrap().times_shown, 2);
    assert_eq!(db.get_lesson("l3").await.unwrap().unwrap().times_shown, 2);

    // The command prints the line to add for a lesson, with the hash of its text.
    let got = tokio::task::spawn_blocking({
        let addr = addr.to_string();
        move || {
            std::process::Command::new(env!("CARGO_BIN_EXE_harbormaster"))
                .args(["approve-lesson", &addr, "l1"])
                .output()
                .unwrap()
        }
    })
    .await
    .unwrap();
    assert!(got.status.success(), "{got:?}");
    assert_eq!(
        String::from_utf8(got.stdout).unwrap(),
        "l1 fbd159b6b66184bf011eab37fd92eb76499a55c0f59a70b19835a3eae433d02c\n"
    );

    let _ = std::fs::remove_file(&path);
}
