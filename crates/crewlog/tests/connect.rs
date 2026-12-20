use crewlog::{Error, Store, connect};

#[tokio::test]
async fn turso_and_sqlite_urls_open_a_database() {
    for scheme in ["turso", "sqlite"] {
        let url = format!("{scheme}://:memory:");
        let s = connect(&url).await.unwrap();
        s.migrate().await.unwrap();
        assert_eq!(s.count_notes().await.unwrap(), 0);
    }
}

#[tokio::test]
async fn unknown_scheme_is_rejected() {
    assert!(matches!(connect("mysql://x").await, Err(Error::Config(_))));
    assert!(matches!(connect("no-scheme").await, Err(Error::Config(_))));
}

#[tokio::test]
async fn postgres_and_mvcc_are_not_built_yet() {
    assert!(matches!(
        connect("postgres://localhost/x").await,
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        connect("turso://:memory:?mvcc").await,
        Err(Error::Unsupported(_))
    ));
}
