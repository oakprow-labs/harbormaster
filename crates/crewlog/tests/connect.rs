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
async fn mvcc_url_opens_a_file_database() {
    let path = std::env::temp_dir().join(format!("crewlog-mvcc-url-{}", std::process::id()));
    let p = path.to_str().unwrap();
    let url = format!("turso://{p}?mvcc");
    let s = connect(&url).await.unwrap();
    s.migrate().await.unwrap();
    assert_eq!(s.count_notes().await.unwrap(), 0);
    drop(s);
    for suffix in ["", "-wal"] {
        let _ = std::fs::remove_file(format!("{p}{suffix}"));
    }
    let _ = std::fs::remove_file(std::path::Path::new(p).with_extension("db-log"));
}

#[tokio::test]
async fn mvcc_in_memory_is_rejected() {
    assert!(matches!(
        connect("turso://:memory:?mvcc").await,
        Err(Error::Unsupported(_))
    ));
}

#[tokio::test]
async fn an_unknown_url_query_is_rejected() {
    assert!(matches!(
        connect("turso://:memory:?foo").await,
        Err(Error::Config(_))
    ));
    assert!(matches!(
        connect("sqlite://:memory:?mvcc=1").await,
        Err(Error::Config(_))
    ));
}
