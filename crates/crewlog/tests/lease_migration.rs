use crewlog::{Store, TursoStore};

const RC1_TASKS: &str = "CREATE TABLE tasks (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    state TEXT NOT NULL,
    owner TEXT,
    version INTEGER NOT NULL
)";

fn path(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("cl-lease-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("crew.db").display().to_string()
}

#[tokio::test]
async fn an_mvcc_database_made_before_leases_gains_the_column_too() {
    let file = path("rc1-mvcc");
    {
        let db = turso::Builder::new_local(&file).build().await.unwrap();
        let c = db.connect().unwrap();
        let mut rows = c.query("PRAGMA journal_mode = 'mvcc'", ()).await.unwrap();
        while rows.next().await.unwrap().is_some() {}
        c.execute(RC1_TASKS, ()).await.unwrap();
        c.execute(
            "INSERT INTO tasks (id, title, state, owner, version) VALUES ('old', 'kept', 'claimed', 'ann', 1)",
            (),
        )
        .await
        .unwrap();
    }
    let s = TursoStore::open_mvcc(&file).await.unwrap();
    s.migrate().await.unwrap();
    s.migrate().await.unwrap();
    let old = s.get_task("old").await.unwrap().unwrap();
    assert_eq!(
        (old.owner.as_deref(), old.version, old.lease_until),
        (Some("ann"), 1, None)
    );
    s.insert_task("new", "x", 0).await.unwrap();
    assert!(s.claim_task_leased("new", "bob", 0, 100, 30).await.unwrap());
}

#[tokio::test]
async fn a_database_made_before_leases_gains_the_column_and_keeps_its_tasks() {
    let file = path("rc1");
    {
        let db = turso::Builder::new_local(&file).build().await.unwrap();
        let c = db.connect().unwrap();
        c.execute(RC1_TASKS, ()).await.unwrap();
        c.execute(
            "INSERT INTO tasks (id, title, state, owner, version) VALUES ('old', 'kept', 'claimed', 'ann', 1)",
            (),
        )
        .await
        .unwrap();
    }
    let s = TursoStore::open(&file).await.unwrap();
    s.migrate().await.unwrap();
    s.migrate().await.unwrap();
    let old = s.get_task("old").await.unwrap().unwrap();
    assert_eq!(
        (old.owner.as_deref(), old.version, old.lease_until),
        (Some("ann"), 1, None)
    );
    s.insert_task("new", "x", 0).await.unwrap();
    assert!(s.claim_task_leased("new", "bob", 0, 100, 30).await.unwrap());
    assert!(
        !s.reclaim_expired("old", "bob", 1, i64::MAX - 1, 30)
            .await
            .unwrap()
    );
}

/// No operation leaves a lease on an open task, so the row is written by hand.
#[tokio::test]
async fn a_claim_replaces_a_lease_left_on_an_open_task() {
    for (name, mode) in [("stale", "wal"), ("stale-mvcc", "mvcc")] {
        let file = path(name);
        {
            let db = turso::Builder::new_local(&file).build().await.unwrap();
            let c = db.connect().unwrap();
            let mut rows = c
                .query(&format!("PRAGMA journal_mode = '{mode}'"), ())
                .await
                .unwrap();
            while rows.next().await.unwrap().is_some() {}
            c.execute(RC1_TASKS, ()).await.unwrap();
            c.execute("ALTER TABLE tasks ADD COLUMN lease_until INTEGER", ())
                .await
                .unwrap();
            c.execute(
                "INSERT INTO tasks (id, title, state, version, lease_until) VALUES ('t1', 'x', 'open', 0, 130)",
                (),
            )
            .await
            .unwrap();
        }
        let s = if mode == "mvcc" {
            TursoStore::open_mvcc(&file).await.unwrap()
        } else {
            TursoStore::open(&file).await.unwrap()
        };
        s.migrate().await.unwrap();
        let before = s.get_task("t1").await.unwrap().unwrap();
        assert_eq!(before.lease_until, Some(130), "{mode}");
        assert!(
            s.claim_task_leased("t1", "bob", 0, 100, 60).await.unwrap(),
            "{mode}"
        );
        let after = s.get_task("t1").await.unwrap().unwrap();
        assert_eq!(after.lease_until, Some(160), "{mode}");
    }
}
