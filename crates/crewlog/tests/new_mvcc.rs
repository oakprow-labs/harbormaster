//! A new MVCC database gets its name when it is complete (ADR 0084). The test that kills
//! the server while it makes one is in `crates/harbormaster/tests/new_mvcc.rs`.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crewlog::{Error, Note, Store, TursoStore};

struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("crewlog-new-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn file(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    /// Every file, with what is in it.
    fn files(&self) -> Vec<(String, Vec<u8>)> {
        let content = |name: String| {
            let content = fs::read(self.file(&name)).unwrap();
            (name, content)
        };
        self.names().into_iter().map(content).collect()
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn note(id: &str) -> Note {
    Note::new(id, 1, "a", "k", "kept")
}

async fn write(store: &TursoStore, id: &str) {
    store.migrate().await.unwrap();
    store.insert_note(&note(id), 0).await.unwrap();
}

async fn refusal(path: &str) -> String {
    match TursoStore::open_mvcc(path).await {
        Ok(_) => panic!("{path} was opened"),
        Err(e) => e.to_string(),
    }
}

/// What a start leaves that was cut off while it made `crew.db`: the first bytes of a
/// database, frames in both logs, and the lock file.
fn leave_an_unfinished_database(folder: &Folder) {
    for (name, content) in [
        ("crew.db.unfinished.db", &b"SQLite format 3\0"[..]),
        ("crew.db.unfinished.db-wal", b"half a frame"),
        ("crew.db.unfinished.db-log", b"half a frame"),
        ("crew.db.unfinished.lock", b""),
    ] {
        fs::write(folder.file(name), content).unwrap();
    }
}

#[tokio::test]
async fn only_the_three_files_of_the_database_remain() {
    for (name, log) in [("crew.db", "crew.db-log"), ("crew", "crew.db-log")] {
        let folder = Folder::new("files");
        let path = folder.file(name);
        let store = TursoStore::open_mvcc(&path).await.unwrap();
        write(&store, "n1").await;
        let mut expected = [name.to_owned(), format!("{name}-wal"), log.to_owned()];
        expected.sort();
        assert_eq!(folder.names(), expected);
        assert!(
            fs::metadata(folder.file(log)).unwrap().len() > 0,
            "the note is in the log under its final name"
        );
        drop(store);

        let store = TursoStore::open_mvcc(&path).await.unwrap();
        assert!(store.get_note("n1").await.unwrap().is_some());
    }
}

#[tokio::test]
async fn what_an_earlier_cut_off_start_left_is_cleared_away() {
    let folder = Folder::new("leftover");
    leave_an_unfinished_database(&folder);
    let store = TursoStore::open_mvcc(&folder.file("crew.db"))
        .await
        .unwrap();
    write(&store, "n1").await;
    assert_eq!(folder.names(), ["crew.db", "crew.db-log", "crew.db-wal"]);
}

#[tokio::test]
async fn an_existing_database_is_kept_when_leftovers_lie_beside_it() {
    let folder = Folder::new("kept");
    let path = folder.file("crew.db");
    write(&TursoStore::open_mvcc(&path).await.unwrap(), "n1").await;
    leave_an_unfinished_database(&folder);
    // A start cut off just after it had named the database leaves it with two names.
    fs::remove_file(folder.file("crew.db.unfinished.db")).unwrap();
    fs::hard_link(&path, folder.file("crew.db.unfinished.db")).unwrap();

    let store = TursoStore::open_mvcc(&path).await.unwrap();
    assert!(store.get_note("n1").await.unwrap().is_some());
    assert_eq!(folder.names(), ["crew.db", "crew.db-log", "crew.db-wal"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stores_that_make_one_database_at_the_same_time_share_it() {
    for round in 0..10 {
        let folder = Folder::new(&format!("same-{round}"));
        let path = folder.file("crew.db");
        let opening: Vec<_> = (0..4)
            .map(|_| {
                let path = path.clone();
                tokio::spawn(async move { TursoStore::open_mvcc(&path).await })
            })
            .collect();
        let mut stores = Vec::new();
        for store in opening {
            stores.push(store.await.unwrap().unwrap());
        }
        write(&stores[0], "n1").await;
        for store in &stores {
            assert!(store.get_note("n1").await.unwrap().is_some());
        }
        assert_eq!(folder.names(), ["crew.db", "crew.db-log", "crew.db-wal"]);
    }
}

#[tokio::test]
async fn a_database_that_another_program_made_during_the_wait_is_not_replaced() {
    let folder = Folder::new("appeared");
    let path = folder.file("crew.db");
    let lock = File::create(folder.file("crew.db.unfinished.lock")).unwrap();
    lock.lock().unwrap();
    let opening = tokio::spawn({
        let path = path.clone();
        async move { TursoStore::open_mvcc(&path).await.map(drop) }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!opening.is_finished(), "another program holds the lock");
    write(&TursoStore::open(&path).await.unwrap(), "n1").await;
    drop(lock);

    let refused = opening.await.unwrap();
    assert!(matches!(refused, Err(Error::Config(_))), "{refused:?}");
    let store = TursoStore::open(&path).await.unwrap();
    assert!(store.get_note("n1").await.unwrap().is_some());
}

/// Those two files may hold the last writes of a database that was moved away.
#[tokio::test]
async fn the_logs_of_a_missing_database_are_not_overwritten() {
    for log in ["crew.db-log", "crew.db-wal"] {
        let folder = Folder::new("orphan");
        let path = folder.file("crew.db");
        write(&TursoStore::open_mvcc(&path).await.unwrap(), "n1").await;
        fs::rename(&path, folder.file("away")).unwrap();
        let frames = fs::read(folder.file("crew.db-log")).unwrap();
        fs::write(folder.file("crew.db-log"), "").unwrap();
        fs::write(folder.file(log), &frames).unwrap();
        let before = folder.files();

        let said = refusal(&path).await;
        assert!(said.contains(&folder.file(log)), "{said}");
        // The empty lock file stays until a database is made.
        fs::remove_file(folder.file("crew.db.unfinished.lock")).unwrap();
        assert!(folder.files() == before, "{:?}", folder.names());

        fs::remove_file(folder.file(log)).unwrap();
        write(&TursoStore::open_mvcc(&path).await.unwrap(), "n2").await;
    }
}

/// Every version up to `0.2.0-alpha.1` made the database under its real name. Cut off
/// before Turso had counted the first page, it left a file on which Turso panics.
fn cut_off_before_the_first_page_counted(path: &str) {
    let mut page = vec![0; 4096];
    page[..16].copy_from_slice(b"SQLite format 3\0");
    // Page size 4096, MVCC in both version bytes, and the three fixed fractions.
    page[16..24].copy_from_slice(&[16, 0, 255, 255, 0, 64, 32, 32]);
    page[27] = 1;
    // An empty table page, after the header of 100 bytes.
    page[100] = 13;
    page[105] = 16;
    fs::write(path, page).unwrap();
}

/// Cut off a little later, it left Turso's own table without its only row. Turso refuses
/// the name of that table to others, so it is put into the finished file.
async fn cut_off_before_the_first_row(path: &str) {
    const OWN: &str = "__turso_internal_mvcc_meta";
    let other = OWN.replace("__", "zz");
    {
        let db = turso::Builder::new_local(path).build().await.unwrap();
        let connection = db.connect().unwrap();
        let table = format!("CREATE TABLE {other}(k TEXT, v INTEGER NOT NULL)");
        connection.execute(table, ()).await.unwrap();
        let checkpoint = "PRAGMA wal_checkpoint(TRUNCATE)";
        let mut rows = connection.query(checkpoint, ()).await.unwrap();
        while rows.next().await.unwrap().is_some() {}
    }
    let mut content = fs::read(path).unwrap();
    for at in 0..content.len() - OWN.len() {
        if content[at..].starts_with(other.as_bytes()) {
            content[at..at + OWN.len()].copy_from_slice(OWN.as_bytes());
        }
    }
    content[18..20].copy_from_slice(&[255, 255]);
    fs::write(path, content).unwrap();
}

#[tokio::test]
async fn a_file_that_an_older_version_left_damaged_is_kept_and_the_error_says_what_to_do() {
    for case in 0..2 {
        let folder = Folder::new(&format!("damaged-{case}"));
        let path = folder.file("crew.db");
        if case == 0 {
            cut_off_before_the_first_page_counted(&path);
        } else {
            cut_off_before_the_first_row(&path).await;
        }
        let before = fs::read(&path).unwrap();
        for _ in 0..2 {
            let said = refusal(&path).await;
            for part in [
                format!("cannot open {path}: "),
                "holds no notes or tasks".to_owned(),
                format!("Delete {path}"),
                folder.file("crew.db-wal"),
                folder.file("crew.db-log"),
            ] {
                assert!(
                    said.contains(&part),
                    "case {case}: {part:?} not in {said:?}"
                );
            }
        }
        assert_eq!(fs::read(&path).unwrap(), before);

        for name in folder.names() {
            fs::remove_file(folder.file(&name)).unwrap();
        }
        write(&TursoStore::open_mvcc(&path).await.unwrap(), "n1").await;
    }
}

/// Its notes are on later pages after a checkpoint, and only in the log before one.
#[tokio::test]
async fn a_damaged_database_that_was_in_use_is_not_called_empty() {
    for checkpoint in [true, false] {
        let folder = Folder::new(&format!("used-{checkpoint}"));
        let path = folder.file("crew.db");
        {
            let store = TursoStore::open_mvcc(&path).await.unwrap();
            write(&store, "n1").await;
            if checkpoint {
                store.checkpoint().await.unwrap();
            }
        }
        let mut content = fs::read(&path).unwrap();
        // The largest share of a page that one row may take: 64 in every database.
        content[21] = 0;
        fs::write(&path, content).unwrap();

        let said = refusal(&path).await;
        assert!(said.contains(&format!("cannot open {path}: ")), "{said}");
        assert!(!said.contains("Delete"), "{said}");
    }
}

#[tokio::test]
async fn an_empty_file_is_filled_in_place() {
    let folder = Folder::new("empty");
    let path = folder.file("crew.db");
    fs::write(&path, "").unwrap();
    write(&TursoStore::open_mvcc(&path).await.unwrap(), "n1").await;
    let store = TursoStore::open_mvcc(&path).await.unwrap();
    assert!(store.get_note("n1").await.unwrap().is_some());
    assert!(Path::new(&folder.file("crew.db-log")).exists());
}
