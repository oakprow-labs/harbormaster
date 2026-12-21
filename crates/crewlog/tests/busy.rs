use std::path::PathBuf;
use std::time::{Duration, Instant};

use crewlog::{Error, Store, TursoStore};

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
    let result = store.insert_task("t1", "blocked").await;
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
    store.insert_task("t1", "waits").await.unwrap();
    release.await.unwrap();

    assert!(store.get_task("t1").await.unwrap().is_some());
    assert!(store.get_task("held").await.unwrap().is_some());
}

#[tokio::test]
async fn a_read_is_not_blocked_by_the_writer() {
    let file = Scratch::new("read");
    let store = TursoStore::open(file.path()).await.unwrap();
    store.migrate().await.unwrap();
    store.insert_task("seen", "before the lock").await.unwrap();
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
    store.insert_task("t0", "first").await.unwrap();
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
    store.insert_task("t0", "first").await.unwrap();
    let holder = lock_holder(file.path()).await;
    holder.execute("ROLLBACK", ()).await.unwrap();
    drop(holder);

    store.checkpoint().await.unwrap();
}
