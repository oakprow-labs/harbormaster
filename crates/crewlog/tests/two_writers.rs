use std::path::PathBuf;
use std::sync::Arc;

use crewlog::{Store, TursoStore};

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        Self(std::env::temp_dir().join(format!("crewlog-two-{tag}-{}.db", std::process::id())))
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

async fn race(a: Arc<TursoStore>, b: Arc<TursoStore>) {
    a.migrate().await.unwrap();
    for round in 0..20 {
        let id = format!("t{round}");
        a.insert_task(&id, "contested", 0).await.unwrap();
        let (ra, rb) = tokio::join!(
            a.claim_task_leased(&id, "a", 0, 0, 30),
            b.claim_task_leased(&id, "b", 0, 0, 30)
        );
        let wins = [ra.unwrap(), rb.unwrap()];
        assert_eq!(
            wins.iter().filter(|w| **w).count(),
            1,
            "round {round}: exactly one claimer wins, got {wins:?}"
        );
        assert_eq!(a.get_task(&id).await.unwrap().unwrap().version, 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_plain_wal_stores_on_one_file_have_one_winner_per_claim() {
    let file = Scratch::new("wal");
    let a = Arc::new(TursoStore::open(file.path()).await.unwrap());
    let b = Arc::new(TursoStore::open(file.path()).await.unwrap());
    race(a, b).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_mvcc_stores_on_one_file_have_one_winner_per_claim() {
    let file = Scratch::new("mvcc");
    let a = Arc::new(TursoStore::open_mvcc(file.path()).await.unwrap());
    let b = Arc::new(TursoStore::open_mvcc(file.path()).await.unwrap());
    race(a, b).await;
}
