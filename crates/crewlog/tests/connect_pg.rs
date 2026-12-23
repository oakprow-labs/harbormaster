use crewlog::{Error, connect};

#[tokio::test]
async fn a_postgres_url_with_no_server_is_a_backend_error_not_a_panic() {
    let r = connect("postgres://nobody@127.0.0.1:1/none").await;
    assert!(matches!(r, Err(Error::Backend(_))));
}

/// Runs only with `HARBORMASTER_TEST_PG_URL` (CI sets it, and `HARBORMASTER_REQUIRE_PG`
/// makes a missing database a failure). Uses the default schema, so every id carries
/// this process's id and nothing here counts rows.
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
async fn a_working_postgres_url_opens_a_store_that_reads_and_writes() {
    let Some(url) = pg_url() else { return };
    let rest = url.split_once("://").unwrap().1;
    for scheme in ["postgres", "postgresql"] {
        read_and_write(&format!("{scheme}://{rest}"), scheme).await;
    }
}

async fn read_and_write(url: &str, scheme: &str) {
    use crewlog::{Db, Note, Store};

    let db = connect(url).await.unwrap();
    assert!(
        matches!(db, Db::Postgres(_)),
        "{scheme}:// should open Postgres"
    );
    db.migrate().await.unwrap();

    let pid = format!("{}-{scheme}", std::process::id());
    let note = Note::new(
        format!("via-connect-{pid}"),
        7,
        "ann",
        "decision",
        format!("connect marker {pid} 100%"),
    );
    db.insert_note(&note, 9).await.unwrap();
    db.insert_note(&note, 10).await.unwrap();
    let mut stored = note;
    stored.received_at = Some(9);
    assert_eq!(db.get_note(&stored.id).await.unwrap(), Some(stored.clone()));
    let found = db
        .search_notes(&format!("marker {pid} 100%"))
        .await
        .unwrap();
    assert_eq!(found, vec![stored]);

    let task = format!("task-via-connect-{pid}");
    db.insert_task(&task, "claimed through connect", 0)
        .await
        .unwrap();
    assert!(db.claim_task_leased(&task, "w1", 0, 0, 30).await.unwrap());
    assert!(!db.claim_task_leased(&task, "w2", 0, 0, 30).await.unwrap());
    let t = db.get_task(&task).await.unwrap().unwrap();
    assert_eq!((t.owner.as_deref(), t.version), (Some("w1"), 1));
}
