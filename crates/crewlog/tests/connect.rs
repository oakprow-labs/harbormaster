use crewlog::{Error, Note, Store, connect};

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

/// Windows takes both kinds of slash; elsewhere the second round repeats the first.
#[tokio::test]
async fn a_path_with_a_space_and_a_non_ascii_letter_opens() {
    let dir = std::env::temp_dir().join(format!("crewlog zo\u{eb} {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("crew.db");
    let native = file.to_str().unwrap().to_owned();
    let slashes = native.replace('\\', "/");
    for (i, path) in [native, slashes].iter().enumerate() {
        let s = connect(&format!("turso://{path}")).await.unwrap();
        s.migrate().await.unwrap();
        let note = Note::new(format!("n{i}"), 1, "a", "k", "b");
        s.insert_note(&note, 0).await.unwrap();
        assert_eq!(
            s.count_notes().await.unwrap(),
            i64::try_from(i).unwrap() + 1
        );
    }
    assert!(file.is_file());
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_missing_folder_is_not_made_and_the_error_names_the_file() {
    let folder = std::env::temp_dir().join(format!("crewlog-no-folder-{}", std::process::id()));
    let file = folder.join("crew.db");
    let path = file.to_str().unwrap();
    for option in ["", "?mvcc"] {
        let Err(Error::Backend(said)) = connect(&format!("turso://{path}{option}")).await else {
            panic!("a database opened in a folder that does not exist");
        };
        assert!(said.contains(&format!("cannot open {path}: ")), "{said}");
        assert!(said.ends_with("entity not found"), "{said}");
    }
    assert!(!folder.exists());
}

#[cfg(windows)]
#[tokio::test]
async fn three_slashes_before_a_drive_letter_are_refused_and_create_no_file() {
    let file =
        std::env::temp_dir().join(format!("crewlog-three-slashes-{}.db", std::process::id()));
    let path = file.to_str().unwrap();
    let Err(Error::Config(said)) = connect(&format!("turso:///{path}")).await else {
        panic!("turso:/// before a drive letter was accepted");
    };
    let right = format!("a Windows path goes straight after the two slashes: turso://{path}");
    assert!(said.ends_with(&right), "{said}");
    assert!(!file.exists());
}
