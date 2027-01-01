//! What the server says about its board at start: whether there is one, how big it is,
//! and for Postgres where it is.

use std::path::PathBuf;

use crewlog::{Db, Note, PgStore, Store, connect};

struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let name = format!("crewlog-count-{tag}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn url(&self) -> String {
        format!("turso://{}", self.0.join("crew.db").display())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn counts_a_board(db: &Db) {
    assert_eq!(db.count_board(10).await.unwrap(), None);
    db.migrate().await.unwrap();
    assert_eq!(db.count_board(10).await.unwrap(), Some((0, 0)));
    for id in ["t1", "t2"] {
        db.insert_task(id, "title", 0).await.unwrap();
    }
    for id in ["n1", "n2", "n3"] {
        let note = Note::new(id, 1, "ann", "decision", "body");
        db.insert_note(&note, 0).await.unwrap();
    }
    assert_eq!(db.count_board(4).await.unwrap(), Some((2, 3)));
    assert_eq!(db.count_board(3).await.unwrap(), Some((2, 3)));
    assert_eq!(db.count_board(2).await.unwrap(), Some((2, 2)));
    assert_eq!(db.count_board(1).await.unwrap(), Some((1, 1)));
    assert_eq!(db.count_board(0).await.unwrap(), Some((0, 0)));
}

#[tokio::test]
async fn a_turso_board_is_counted_no_further_than_asked() {
    let folder = Folder::new("wal");
    counts_a_board(&connect(&folder.url()).await.unwrap()).await;
}

#[tokio::test]
async fn an_mvcc_board_is_counted_no_further_than_asked() {
    let folder = Folder::new("mvcc");
    let url = format!("{}?mvcc", folder.url());
    counts_a_board(&connect(&url).await.unwrap()).await;
}

fn pg_url() -> Option<String> {
    let url = std::env::var("HARBORMASTER_TEST_PG_URL").ok();
    if url.is_none() {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
    }
    url
}

#[tokio::test]
async fn a_postgres_board_is_counted_no_further_than_asked() {
    let Some(url) = pg_url() else { return };
    let schema = format!("count_board_{}", std::process::id());
    let store = PgStore::open_in_schema(&url, &schema).await.unwrap();
    counts_a_board(&Db::Postgres(store)).await;
}
