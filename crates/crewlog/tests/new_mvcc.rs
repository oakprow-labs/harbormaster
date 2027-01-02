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

/// Leaves a directory in place of the file `name`: it cannot be opened, locked or removed as
/// a file, whoever runs the test, as another user's file cannot.
fn leave_what_cannot_be_cleared(folder: &Folder, name: &str) {
    leave_an_unfinished_database(folder);
    fs::remove_file(folder.file(name)).unwrap();
    fs::create_dir(folder.file(name)).unwrap();
}

const LEFTOVERS: [&str; 4] = [
    "crew.db.unfinished.lock",
    "crew.db.unfinished.db",
    "crew.db.unfinished.db-wal",
    "crew.db.unfinished.db-log",
];

#[tokio::test]
async fn an_existing_database_opens_beside_leftovers_that_cannot_be_cleared() {
    for name in LEFTOVERS {
        let folder = Folder::new("stuck");
        let path = folder.file("crew.db");
        write(&TursoStore::open_mvcc(&path).await.unwrap(), "n1").await;
        leave_what_cannot_be_cleared(&folder, name);
        for _ in 0..2 {
            let store = TursoStore::open_mvcc(&path).await.unwrap();
            assert!(store.get_note("n1").await.unwrap().is_some());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_existing_database_opens_while_another_program_keeps_the_lock_file() {
    let folder = Folder::new("held");
    let path = folder.file("crew.db");
    write(&TursoStore::open_mvcc(&path).await.unwrap(), "n1").await;
    leave_an_unfinished_database(&folder);
    let lock = File::create(folder.file("crew.db.unfinished.lock")).unwrap();
    lock.lock().unwrap();
    let before = folder.names();
    let store = TursoStore::open_mvcc(&path).await.unwrap();
    assert!(store.get_note("n1").await.unwrap().is_some());
    assert_eq!(
        folder.names(),
        before,
        "only who holds the lock may clear up"
    );
}

/// Only a file that was empty at the start can still be half filled.
#[tokio::test(start_paused = true)]
async fn a_database_completed_during_the_wait_opens_while_the_lock_stays_held() {
    let made = Folder::new("completed-source");
    write(
        &TursoStore::open_mvcc(&made.file("crew.db")).await.unwrap(),
        "n1",
    )
    .await;
    let folder = Folder::new("completed");
    let path = folder.file("crew.db");
    let lock = File::create(folder.file("crew.db.unfinished.lock")).unwrap();
    lock.lock().unwrap();
    let opening = tokio::spawn({
        let path = path.clone();
        async move { TursoStore::open_mvcc(&path).await }
    });
    tokio::task::yield_now().await;
    assert!(!opening.is_finished(), "another program holds the lock");
    // The database gets its name last.
    let mut names = made.names();
    names.reverse();
    for name in names {
        fs::rename(made.file(&name), folder.file(&name)).unwrap();
    }

    let store = opening.await.unwrap().unwrap();
    assert!(store.get_note("n1").await.unwrap().is_some());
}

/// Another program that holds the lock may be filling the file, so it is not opened.
#[tokio::test(start_paused = true)]
async fn an_empty_file_is_not_opened_while_another_program_keeps_the_lock_file() {
    let folder = Folder::new("empty-locked");
    let path = folder.file("crew.db");
    File::create(&path).unwrap();
    let lock_file = folder.file("crew.db.unfinished.lock");
    let lock = File::create(&lock_file).unwrap();
    lock.lock().unwrap();
    let opening = tokio::spawn(async move { refusal(&path).await });
    tokio::task::yield_now().await;
    assert!(!opening.is_finished(), "another program holds the lock");
    fs::write(folder.file("crew.db"), "half made").unwrap();

    let said = opening.await.unwrap();
    assert!(said.contains(&lock_file), "{said:?}");
}

#[tokio::test(start_paused = true)]
async fn a_file_that_appears_empty_during_the_wait_is_not_opened_while_the_lock_stays_held() {
    let folder = Folder::new("appears-empty");
    let path = folder.file("crew.db");
    let lock_file = folder.file("crew.db.unfinished.lock");
    let lock = File::create(&lock_file).unwrap();
    lock.lock().unwrap();
    let opening = tokio::spawn(async move { refusal(&path).await });
    tokio::task::yield_now().await;
    assert!(!opening.is_finished(), "another program holds the lock");
    File::create(folder.file("crew.db")).unwrap();

    let said = opening.await.unwrap();
    assert!(said.contains(&lock_file), "{said:?}");
}

/// Without the lock, two programs could make one database at the same time.
#[tokio::test]
async fn a_missing_database_is_not_made_beside_leftovers_that_cannot_be_cleared() {
    for name in LEFTOVERS {
        let folder = Folder::new("stuck-new");
        let path = folder.file("crew.db");
        leave_what_cannot_be_cleared(&folder, name);
        let said = refusal(&path).await;
        for part in [format!("cannot make {path}: "), folder.file(name)] {
            assert!(said.contains(&part), "{part:?} not in {said:?}");
        }
        assert!(!Path::new(&path).exists());
    }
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

/// An empty file is filled in place under the lock too, so two programs that start on it
/// do not both change its mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stores_that_fill_one_empty_file_at_the_same_time_share_it() {
    for round in 0..10 {
        let folder = Folder::new(&format!("empty-same-{round}"));
        let path = folder.file("crew.db");
        fs::write(&path, "").unwrap();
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

#[cfg(unix)]
#[tokio::test]
async fn an_empty_file_behind_a_link_is_filled_beside_the_link() {
    let folder = Folder::new("empty-link");
    let link = link(&folder);
    fs::write(folder.file("crew.db"), "").unwrap();
    write(&TursoStore::open_mvcc(&link).await.unwrap(), "n1").await;
    assert_eq!(
        folder.names(),
        [
            "crew.db",
            "crew.db-log",
            "link.db",
            "link.db-wal",
            "second.db"
        ]
    );
    let store = TursoStore::open_mvcc(&link).await.unwrap();
    assert!(store.get_note("n1").await.unwrap().is_some());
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

/// `link.db`, which leads to `crew.db` by way of a second link. Turso puts the WAL beside
/// the link that it is given, and the MVCC log beside the database.
#[cfg(unix)]
fn link(folder: &Folder) -> String {
    for (from, to) in [("link.db", "second.db"), ("second.db", "crew.db")] {
        std::os::unix::fs::symlink(to, folder.file(from)).unwrap();
    }
    folder.file("link.db")
}

#[cfg(unix)]
#[tokio::test]
async fn a_new_database_behind_a_link_is_made_beside_its_own_name() {
    let folder = Folder::new("link");
    let link = link(&folder);
    leave_an_unfinished_database(&folder);
    write(&TursoStore::open_mvcc(&link).await.unwrap(), "n1").await;
    let expected = [
        "crew.db",
        "crew.db-log",
        "link.db",
        "link.db-wal",
        "second.db",
    ];
    assert_eq!(folder.names(), expected);
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());

    let store = TursoStore::open_mvcc(&link).await.unwrap();
    assert!(store.get_note("n1").await.unwrap().is_some());
}

/// Turso would read an old WAL beside the link into the new database.
#[cfg(unix)]
#[tokio::test]
async fn the_logs_of_a_missing_database_behind_a_link_are_not_overwritten() {
    for log in ["link.db-wal", "crew.db-wal", "crew.db-log"] {
        let folder = Folder::new("link-orphan");
        let link = link(&folder);
        fs::write(folder.file(log), "frames").unwrap();
        let said = refusal(&link).await;
        assert!(said.contains(&folder.file(log)), "{said}");
        assert!(!folder.names().contains(&"crew.db".to_owned()));
        assert_eq!(fs::read(folder.file(log)).unwrap(), b"frames");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn links_that_lead_nowhere_are_refused() {
    let folder = Folder::new("loop");
    for (from, to) in [("crew.db", "other.db"), ("other.db", "crew.db")] {
        std::os::unix::fs::symlink(to, folder.file(from)).unwrap();
    }
    let said = refusal(&folder.file("crew.db")).await;
    assert!(said.contains("cannot open"), "{said}");
    assert_eq!(folder.names(), ["crew.db", "other.db"]);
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

/// Two pages: the schema and one empty table.
async fn make_a_plain_database(path: &str, table: &str) {
    let db = turso::Builder::new_local(path).build().await.unwrap();
    let connection = db.connect().unwrap();
    let table = format!("CREATE TABLE {table}(k TEXT, v INTEGER NOT NULL)");
    connection.execute(table, ()).await.unwrap();
    let checkpoint = "PRAGMA wal_checkpoint(TRUNCATE)";
    let mut rows = connection.query(checkpoint, ()).await.unwrap();
    while rows.next().await.unwrap().is_some() {}
}

/// Cut off a little later, it left Turso's own table without its only row. Turso refuses
/// the name of that table to others, so it is put into the finished file.
async fn cut_off_before_the_first_row(path: &str) {
    const OWN: &str = "__turso_internal_mvcc_meta";
    let other = OWN.replace("__", "zz");
    make_a_plain_database(path, &other).await;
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
        damage(&path);
        assert_not_called_empty(&path).await;
    }
}

fn damage(path: &str) {
    let mut content = fs::read(path).unwrap();
    // The largest share of a page that one row may take: 64 in every database.
    content[21] = 0;
    fs::write(path, content).unwrap();
}

async fn assert_not_called_empty(path: &str) {
    let said = refusal(path).await;
    assert!(said.contains(&format!("cannot open {path}: ")), "{said}");
    assert!(!said.contains("Delete"), "{said}");
}

/// A cut leaves two pages at most. A third one, counted in the header or there in the file,
/// may hold somebody's tables.
#[tokio::test]
async fn a_damaged_file_with_more_than_two_pages_is_not_called_empty() {
    for (counted, bytes, empty) in [(2, 8192, true), (3, 8192, false), (2, 8193, false)] {
        let folder = Folder::new("third-page");
        let path = folder.file("crew.db");
        cut_off_before_the_first_row(&path).await;
        damage(&path);
        let mut content = fs::read(&path).unwrap();
        assert_eq!((content[31], content.len()), (2, 8192));
        content[31] = counted;
        content.resize(bytes, 0);
        fs::write(&path, content).unwrap();
        let said = refusal(&path).await;
        assert_eq!(
            said.contains("Delete"),
            empty,
            "{counted} pages counted, {bytes} bytes: {said}"
        );
    }
}

#[tokio::test]
async fn a_damaged_small_database_of_another_program_is_not_called_empty() {
    let folder = Folder::new("other-program");
    let path = folder.file("crew.db");
    make_a_plain_database(&path, "theirs").await;
    assert_eq!(fs::metadata(&path).unwrap().len(), 2 * 4096);
    damage(&path);
    assert_not_called_empty(&path).await;
}

/// Turso empties a WAL without a commit itself, but not when it already refuses the header.
#[tokio::test]
async fn a_damaged_file_with_a_wal_that_holds_data_is_not_called_empty() {
    let folder = Folder::new("wal");
    let path = folder.file("crew.db");
    cut_off_before_the_first_page_counted(&path);
    damage(&path);
    fs::write(folder.file("crew.db-wal"), "frames").unwrap();
    assert_not_called_empty(&path).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_damaged_database_behind_a_link_that_was_in_use_is_not_called_empty() {
    let folder = Folder::new("link-used");
    let link = link(&folder);
    write(&TursoStore::open_mvcc(&link).await.unwrap(), "n1").await;
    assert!(fs::metadata(folder.file("crew.db-log")).unwrap().len() > 56);
    damage(&link);
    assert_not_called_empty(&link).await;
}

/// To delete the link would not help: the next start would make its database elsewhere.
#[cfg(unix)]
#[tokio::test]
async fn the_error_about_a_damaged_file_behind_a_link_names_the_files_and_not_the_link() {
    let folder = Folder::new("link-damaged");
    let link = link(&folder);
    let path = folder.file("crew.db");
    cut_off_before_the_first_page_counted(&path);
    let said = refusal(&link).await;
    let files = format!("Delete {path}, {link}-wal and {path}-log, then");
    assert!(said.contains(&files), "{files:?} not in {said:?}");

    for name in ["crew.db", "link.db-wal", "crew.db-log"] {
        let _ = fs::remove_file(folder.file(name));
    }
    write(&TursoStore::open_mvcc(&link).await.unwrap(), "n1").await;
    assert!(Path::new(&path).exists());
}

/// Turso replaces such bytes in the name of the MVCC log only.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_link_to_a_name_that_is_not_utf8_is_refused_or_not_called_empty() {
    use std::os::unix::ffi::OsStrExt;
    let folder = Folder::new("bytes");
    let link = folder.file("link.db");
    let name = std::ffi::OsStr::from_bytes(b"crew\xff.db");
    std::os::unix::fs::symlink(name, &link).unwrap();
    let said = refusal(&link).await;
    assert!(said.contains("not UTF-8"), "{said}");

    let _ = fs::remove_file(folder.0.join(name));
    cut_off_before_the_first_page_counted(&link);
    assert_not_called_empty(&link).await;
}

/// Its owner may make files in it but not list them, so it cannot be flushed.
#[cfg(unix)]
#[tokio::test]
async fn a_folder_that_cannot_be_flushed_does_not_fail_the_first_start() {
    use std::os::unix::fs::PermissionsExt;
    let folder = Folder::new("unreadable");
    fs::set_permissions(&folder.0, fs::Permissions::from_mode(0o300)).unwrap();
    let opened = TursoStore::open_mvcc(&folder.file("crew.db")).await;
    fs::set_permissions(&folder.0, fs::Permissions::from_mode(0o700)).unwrap();
    write(&opened.unwrap(), "n1").await;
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
