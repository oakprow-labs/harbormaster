use std::path::{Path, PathBuf};

use crewlog::{Store, TursoStore};

fn wal_size(db: &str) -> u64 {
    std::fs::metadata(format!("{db}-wal"))
        .map(|m| m.len())
        .unwrap_or(0)
}

fn temp_db(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("crewlog-{tag}-{}.db", std::process::id()))
}

fn cleanup(path: &Path) {
    let p = path.to_str().unwrap();
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{p}{suffix}"));
    }
}

#[tokio::test]
async fn truncate_checkpoint_empties_the_wal_and_keeps_the_data() {
    let path = temp_db("ckpt");
    let p = path.to_str().unwrap();
    let s = TursoStore::open(p).await.unwrap();
    s.migrate().await.unwrap();
    for i in 0..500 {
        let body = format!("note number {i} {}", "x".repeat(200));
        s.insert_note(
            &crewlog::Note::new(format!("n{i}"), i, "t", "observation", body),
            0,
        )
        .await
        .unwrap();
    }
    let before = wal_size(p);
    assert!(before > 50_000, "the WAL should have grown, was {before}");

    s.checkpoint().await.unwrap();

    assert_eq!(wal_size(p), 0, "TRUNCATE leaves an empty WAL");
    assert_eq!(s.count_notes().await.unwrap(), 500);
    assert!(s.get_note("n499").await.unwrap().is_some());
    cleanup(&path);
}

#[tokio::test]
async fn checkpoint_on_an_empty_database_is_harmless() {
    let s = TursoStore::open(":memory:").await.unwrap();
    s.migrate().await.unwrap();
    s.checkpoint().await.unwrap();
    assert_eq!(s.count_notes().await.unwrap(), 0);
}

#[tokio::test]
async fn scheduled_checkpoints_keep_the_wal_small() {
    use std::sync::Arc;
    use std::time::Duration;

    let path = temp_db("sched");
    let p = path.to_str().unwrap();
    let s = Arc::new(TursoStore::open(p).await.unwrap());
    s.migrate().await.unwrap();
    for i in 0..300 {
        let body = "y".repeat(300);
        s.insert_note(
            &crewlog::Note::new(format!("n{i}"), i, "t", "observation", body),
            0,
        )
        .await
        .unwrap();
    }
    assert!(wal_size(p) > 50_000);

    let task = TursoStore::checkpoint_every(&s, Duration::from_millis(50));
    let mut waited = 0;
    while wal_size(p) != 0 && waited < 100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        waited += 1;
    }
    assert_eq!(wal_size(p), 0, "the schedule should have emptied the WAL");
    assert_eq!(s.count_notes().await.unwrap(), 300);

    drop(task);
    cleanup(&path);
}

#[tokio::test]
async fn schedule_ends_when_the_store_is_dropped() {
    use std::sync::Arc;
    use std::time::Duration;

    let s = Arc::new(TursoStore::open(":memory:").await.unwrap());
    let task = TursoStore::checkpoint_every(&s, Duration::from_millis(10));
    drop(s);
    let mut waited = 0;
    while !task.is_finished() && waited < 100 {
        tokio::time::sleep(Duration::from_millis(10)).await;
        waited += 1;
    }
    assert!(task.is_finished());
}

#[tokio::test]
async fn a_connected_database_checkpoints_on_a_schedule() {
    use std::sync::Arc;
    use std::time::Duration;

    let path = temp_db("db-sched");
    let p = path.to_str().unwrap();
    let db = Arc::new(crewlog::connect(&format!("turso://{p}")).await.unwrap());
    db.migrate().await.unwrap();
    for i in 0..300 {
        let note = crewlog::Note::new(format!("n{i}"), i, "t", "observation", "z".repeat(300));
        db.insert_note(&note, 0).await.unwrap();
    }
    assert!(wal_size(p) > 50_000);

    let task = crewlog::Db::checkpoint_every(&db, Duration::from_millis(50));
    let mut waited = 0;
    while wal_size(p) != 0 && waited < 100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        waited += 1;
    }
    assert_eq!(wal_size(p), 0);
    drop(task);
    cleanup(&path);
}

/// The error handler belongs to the schedule, so it is dropped when the schedule ends. The
/// clock is paused and no tick is due before the wait ends.
#[tokio::test(start_paused = true)]
async fn dropping_the_handle_stops_the_schedule() {
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    const HOUR: Duration = Duration::from_secs(60 * 60);

    let store = Arc::new(TursoStore::open(":memory:").await.unwrap());
    let (held, gone) = oneshot::channel::<()>();
    let task = TursoStore::checkpoint_every_with(&store, DAY, move |_| {
        let _ = &held;
    });
    drop(task);
    assert!(timeout(HOUR, gone).await.is_ok(), "TursoStore");

    let db = Arc::new(crewlog::connect("turso://:memory:").await.unwrap());
    let (held, gone) = oneshot::channel::<()>();
    let task = crewlog::Db::checkpoint_every_with(&db, DAY, move |_| {
        let _ = &held;
    });
    drop(task);
    assert!(timeout(HOUR, gone).await.is_ok(), "Db");
}
