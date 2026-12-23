use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crewlog::{Db, Error, Store, TursoStore, connect};

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        Self(std::env::temp_dir().join(format!("crewlog-busy-{tag}-{}.db", std::process::id())))
    }

    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.path()));
        }
        let _ = std::fs::remove_file(std::path::Path::new(self.path()).with_extension("db-log"));
    }
}

/// A second connection that holds the database's write lock until committed.
async fn lock_holder(path: &str) -> turso::Connection {
    let db = turso::Builder::new_local(path).build().await.unwrap();
    let conn = db.connect().unwrap();
    conn.execute("BEGIN IMMEDIATE", ()).await.unwrap();
    conn.execute(
        "INSERT INTO tasks (id, title, state, owner, version) VALUES ('held', 'x', 'open', NULL, 0)",
        (),
    )
    .await
    .unwrap();
    conn
}

/// The sleeps between 8 attempts: 5, 10, 20, 40, 80, 160 and 320 ms.
const TOTAL_BACKOFF: Duration = Duration::from_millis(635);

#[tokio::test]
async fn a_write_that_stays_blocked_fails_with_busy_after_eight_attempts() {
    let file = Scratch::new("blocked");
    let store = TursoStore::open(file.path()).await.unwrap();
    store.migrate().await.unwrap();
    let holder = lock_holder(file.path()).await;

    let started = Instant::now();
    let result = store.insert_task("t1", "blocked", 0).await;
    let waited = started.elapsed();

    assert!(
        matches!(result, Err(Error::Busy { attempts: 8 })),
        "expected Busy after 8 attempts, got {result:?}"
    );
    assert!(
        waited >= TOTAL_BACKOFF,
        "the retries should back off for at least {TOTAL_BACKOFF:?}, took {waited:?}"
    );
    assert!(
        waited < TOTAL_BACKOFF * 4,
        "the retries should be bounded, took {waited:?}"
    );
    holder.execute("ROLLBACK", ()).await.unwrap();
}

#[tokio::test]
async fn a_write_blocked_for_a_while_succeeds_once_the_lock_is_released() {
    let file = Scratch::new("released");
    let store = TursoStore::open(file.path()).await.unwrap();
    store.migrate().await.unwrap();
    let holder = lock_holder(file.path()).await;

    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        holder.execute("COMMIT", ()).await.unwrap();
    });
    store.insert_task("t1", "waits", 0).await.unwrap();
    release.await.unwrap();

    assert!(store.get_task("t1").await.unwrap().is_some());
    assert!(store.get_task("held").await.unwrap().is_some());
}

#[tokio::test]
async fn a_read_is_not_blocked_by_the_writer() {
    let file = Scratch::new("read");
    let store = TursoStore::open(file.path()).await.unwrap();
    store.migrate().await.unwrap();
    store
        .insert_task("seen", "before the lock", 0)
        .await
        .unwrap();
    let holder = lock_holder(file.path()).await;

    assert!(store.get_task("seen").await.unwrap().is_some());
    assert!(store.get_task("held").await.unwrap().is_none());
    holder.execute("ROLLBACK", ()).await.unwrap();
}

#[tokio::test]
async fn a_checkpoint_blocked_by_a_writer_fails_with_busy() {
    let file = Scratch::new("ckpt-blocked");
    let store = TursoStore::open(file.path()).await.unwrap();
    store.migrate().await.unwrap();
    store.insert_task("t0", "first", 0).await.unwrap();
    let holder = lock_holder(file.path()).await;

    let result = store.checkpoint().await;

    assert!(
        matches!(result, Err(Error::Busy { attempts: 8 })),
        "a checkpoint that could not run must not report success, got {result:?}"
    );
    drop(holder);
}

#[tokio::test]
async fn a_checkpoint_succeeds_once_the_writer_is_gone() {
    let file = Scratch::new("ckpt-freed");
    let store = TursoStore::open(file.path()).await.unwrap();
    store.migrate().await.unwrap();
    store.insert_task("t0", "first", 0).await.unwrap();
    let holder = lock_holder(file.path()).await;
    holder.execute("ROLLBACK", ()).await.unwrap();
    drop(holder);

    store.checkpoint().await.unwrap();
}

#[tokio::test]
async fn a_scheduled_checkpoint_reports_its_failure_and_keeps_running() {
    let file = Scratch::new("ckpt-reported");
    let store = Arc::new(TursoStore::open(file.path()).await.unwrap());
    store.migrate().await.unwrap();
    store.insert_task("t0", "first", 0).await.unwrap();
    let holder = lock_holder(file.path()).await;
    let (tx, rx) = mpsc::channel();

    let task = TursoStore::checkpoint_every_with(&store, Duration::from_millis(20), move |e| {
        let _ = tx.send(e);
    });

    assert_reported_then_recovers(&file, holder, rx).await;
    drop(task);
}

#[tokio::test]
async fn a_scheduled_checkpoint_on_a_connected_database_reports_its_failure() {
    let file = Scratch::new("ckpt-db-reported");
    let url = format!("turso://{}", file.path());
    let db = Arc::new(connect(&url).await.unwrap());
    db.migrate().await.unwrap();
    db.insert_task("t0", "first", 0).await.unwrap();
    let holder = lock_holder(file.path()).await;
    let (tx, rx) = mpsc::channel();

    let task = Db::checkpoint_every_with(&db, Duration::from_millis(20), move |e| {
        let _ = tx.send(e);
    });

    assert_reported_then_recovers(&file, holder, rx).await;
    drop(task);
}

async fn assert_reported_then_recovers(
    file: &Scratch,
    holder: turso::Connection,
    errors: mpsc::Receiver<Error>,
) {
    let wal = format!("{}-wal", file.path());
    let wal_size = || std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);

    let reported = wait_for(|| errors.try_recv().ok()).await;
    assert!(
        matches!(reported, Some(Error::Busy { attempts: 8 })),
        "expected the blocked checkpoint to be reported, got {reported:?}"
    );
    assert!(wal_size() > 0);

    holder.execute("ROLLBACK", ()).await.unwrap();
    drop(holder);
    let emptied = wait_for(|| (wal_size() == 0).then_some(())).await;
    assert!(emptied.is_some(), "the schedule should survive a failure");
}

async fn wait_for<T>(mut ready: impl FnMut() -> Option<T>) -> Option<T> {
    for _ in 0..500 {
        if let Some(value) = ready() {
            return Some(value);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    None
}
