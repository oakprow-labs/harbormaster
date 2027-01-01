//! Makes a new MVCC database so that a start that is cut off leaves nothing under the
//! database's own name (ADR 0084).

use std::fmt::Display;
use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::{Error, TursoStore, private};

/// About 10 seconds; making a database takes a few flushes to the disk.
const LOCK_ATTEMPTS: u32 = 1000;
const LOCK_PAUSE: Duration = Duration::from_millis(10);

fn with_ending(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ending);
    name.into()
}

/// A database, its MVCC log and its WAL, as Turso names them (ADR 0027).
fn names(database: &Path) -> [PathBuf; 3] {
    [
        database.into(),
        database.with_extension("db-log"),
        with_ending(database, "-wal"),
    ]
}

/// Where the database at `path` lies, or will lie: `path`, or what it leads to as a link.
fn behind_links(path: &Path) -> PathBuf {
    let mut path = path.to_owned();
    // Linux follows no more than 40 links either.
    for _ in 0..40 {
        let Ok(next) = fs::read_link(&path) else {
            break;
        };
        path = path.parent().unwrap_or(Path::new("")).join(next);
    }
    path
}

/// The [`names`] of the database behind `path`, and last the WAL that Turso uses for it.
/// If `path` is a link, that WAL lies beside the link, but the MVCC log beside the database.
pub(crate) fn files(path: &str) -> [PathBuf; 4] {
    let path = Path::new(path);
    let [database, log, wal] = names(&behind_links(path));
    [database, log, wal, with_ending(path, "-wal")]
}

fn is_at_most(bytes: u64, file: &Path) -> bool {
    match fs::metadata(file) {
        Ok(metadata) => metadata.len() <= bytes,
        Err(e) => e.kind() == ErrorKind::NotFound,
    }
}

/// Whether `file` is there and holds nothing.
fn is_empty(file: &Path) -> bool {
    fs::metadata(file).is_ok_and(|metadata| metadata.len() == 0)
}

/// Makes the database at `path` for its owner alone where it is new, and then its WAL.
/// A file that holds no page has no database in it yet, so the WAL beside it is new too.
pub(crate) fn make_private(path: &str) {
    let [database, _, _, wal] = files(path);
    // Read before the database: Turso writes the first page before it fills the WAL, so
    // no running server has a WAL with data beside an empty database.
    let left_over = !is_at_most(0, &wal);
    if private::create(&database) || is_empty(&database) {
        // Turso drops such a WAL and makes it again with the usual mode.
        if left_over {
            private::empty(&wal);
        } else {
            private::create_or_restrict(&wal);
        }
    }
}

/// Makes the MVCC log of an empty database file for its owner alone.
pub(crate) fn make_log_private(path: &str) {
    let [database, log, ..] = files(path);
    if is_empty(&database) {
        private::create_or_restrict(&log);
    }
}

fn cannot_make(database: &Path, why: impl Display) -> Error {
    Error::Backend(format!("cannot make {}: {why}", database.display()))
}

fn failed(database: &Path, file: &Path, e: &io::Error) -> Error {
    cannot_make(database, format_args!("{}: {e}", file.display()))
}

fn clear(files: &[PathBuf], database: &Path) -> Result<(), Error> {
    for file in files {
        match fs::remove_file(file) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(failed(database, file, &e)),
            _ => {}
        }
    }
    Ok(())
}

/// Makes the database at `path`, or behind it if it is a link, unless a file is there.
///
/// The lock file keeps two programs from working on the same unfinished files. It is
/// made first and removed last, so an existing database without one beside it needs
/// nothing cleared away.
pub(crate) async fn make_if_missing(path: &str) -> Result<(), Error> {
    let files = files(path);
    let database = &files[0];
    let folder = match database.parent() {
        Some(folder) if folder.as_os_str().is_empty() => Path::new("."),
        Some(folder) => folder,
        None => return Ok(()),
    };
    let lock_file = with_ending(database, ".unfinished.lock");
    let nothing_to_do = database.exists() && !lock_file.exists();
    // Turso names the missing folder in its own error.
    if nothing_to_do || !folder.is_dir() {
        return Ok(());
    }
    match make_under_lock(&files, &lock_file, folder).await {
        // The lock file guards only the making. Turso takes a lock of its own on every
        // database it opens, and that one keeps a second server out.
        Err(_) if database.exists() => Ok(()),
        made => made,
    }
}

async fn make_under_lock(
    [database, logs @ ..]: &[PathBuf; 4],
    lock_file: &Path,
    folder: &Path,
) -> Result<(), Error> {
    // The log's name replaces the extension, so `.unfinished` alone would give a
    // database without one the same log as its unfinished file.
    let unfinished = names(&with_ending(database, ".unfinished.db"));
    let _lock = lock(database, lock_file, LOCK_ATTEMPTS).await?;
    clear(&unfinished, database)?;
    let made = if database.exists() {
        Ok(())
    } else {
        make(database, logs, &unfinished, folder).await
    };
    let cleared = clear(&unfinished, database);
    made?;
    cleared?;
    // Whoever still waits for this lock file finds the database and makes nothing.
    let _ = fs::remove_file(lock_file);
    Ok(())
}

async fn lock(database: &Path, lock_file: &Path, attempts: u32) -> Result<File, Error> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_file)
        .map_err(|e| failed(database, lock_file, &e))?;
    for _ in 0..attempts {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => tokio::time::sleep(LOCK_PAUSE).await,
            Err(TryLockError::Error(e)) => return Err(failed(database, lock_file, &e)),
        }
    }
    let lock_file = lock_file.display();
    Err(cannot_make(
        database,
        format_args!("another program has been making it for too long; it holds {lock_file}"),
    ))
}

async fn make_in_one_file(name: &str) -> Result<(), Error> {
    let store = TursoStore::open(name).await?;
    store.journal_mode_set("mvcc").await?;
    store.checkpoint().await
}

/// Makes a complete database under the `unfinished` names, then gives it the name `database`.
async fn make(
    database: &Path,
    logs: &[PathBuf],
    unfinished: &[PathBuf; 3],
    folder: &Path,
) -> Result<(), Error> {
    if let Some(log) = logs.iter().find(|log| !is_at_most(0, log)) {
        return Err(Error::Config(format!(
            "{} does not exist, but {} is there and holds data. Put its database back, or \
             move that file away if no other database uses it",
            database.display(),
            log.display()
        )));
    }

    let [file, unfinished_logs @ ..] = unfinished;
    let Some(name) = file.to_str() else {
        return Err(Error::Config(format!(
            "cannot make {}: its name is not UTF-8",
            database.display()
        )));
    };
    make_in_one_file(name).await.map_err(|e| match e {
        Error::Backend(why) => cannot_make(database, why),
        e => cannot_make(database, e),
    })?;
    // Only the database file gets the new name, so nothing may be left in the logs.
    if let Some(log) = unfinished_logs.iter().find(|log| !is_at_most(0, log)) {
        let log = log.display();
        return Err(cannot_make(
            database,
            format_args!("{log} is not empty after a checkpoint"),
        ));
    }
    File::options()
        .write(true)
        .open(file)
        .and_then(|file| file.sync_all())
        .map_err(|e| failed(database, file, &e))?;

    // Only a new database gets here, so the logs that Turso will use for it are new too.
    // A name that is taken, by a link loop too, is not a new database.
    if let [log, _, wal] = logs
        && database.symlink_metadata().is_err()
    {
        private::create_or_restrict(log);
        private::create_or_restrict(wal);
    }
    // A rename would replace a file that another program has made here in the meantime.
    if let Err(e) = fs::hard_link(file, database)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(cannot_make(
            database,
            format_args!("the hard link that gives a new MVCC database its name failed: {e}"),
        ));
    }
    // The database is complete and has its name, and the next start would use it without
    // this. Some file systems cannot flush a folder; Windows cannot open one as a file.
    if cfg!(unix) {
        let _ = File::open(folder).and_then(|folder| folder.sync_all());
    }
    Ok(())
}

/// Whether the database at `path`, which cannot be opened, is one that was cut off while
/// it was made in place and so holds nothing, as [`make`] now avoids. The first page is
/// the schema and the second is Turso's own table. The tables of a store would be on
/// later pages, or still in one of the logs. Turso writes the log of a database whose name
/// is not UTF-8 under another name, so that one is never said to hold nothing.
pub(crate) fn holds_nothing(path: &str) -> bool {
    const PAGE: u64 = 4096;
    const LOG_HEADER: u64 = 56;
    const MVCC: u8 = 255;
    let [database, log, wals @ ..] = files(path);
    let mut header = [0; 32];
    let read = File::open(&database).and_then(|mut file| file.read_exact(&mut header));
    let pages = u32::from_be_bytes([header[28], header[29], header[30], header[31]]);
    read.is_ok()
        && database.to_str().is_some()
        && header[18] == MVCC
        && pages <= 2
        && is_at_most(2 * PAGE, &database)
        && is_at_most(LOG_HEADER, &log)
        && wals.iter().all(|wal| is_at_most(0, wal))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(tag: &str) -> PathBuf {
        let name = format!("crewlog-make-{tag}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[tokio::test]
    async fn a_file_that_appears_while_the_database_is_made_is_not_replaced() {
        let folder = folder("appears");
        let path = folder.join("crew.db");
        fs::write(&path, "made by another program").unwrap();
        make(&path, &[], &names(&folder.join("unfinished.db")), &folder)
            .await
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"made by another program");
        let _ = fs::remove_dir_all(&folder);
    }

    #[tokio::test]
    async fn a_hard_link_that_fails_for_another_reason_does_not_blame_the_file_system() {
        let folder = folder("no-link");
        let path = folder.join("missing/crew.db");
        let unfinished = names(&folder.join("unfinished.db"));
        let said = make(&path, &[], &unfinished, &folder).await.unwrap_err();
        let said = said.to_string();
        assert!(said.contains("hard link"), "{said}");
        assert!(!said.contains("file system"), "{said}");
        let _ = fs::remove_dir_all(&folder);
    }

    /// `/dev/full` can be opened as each of the files, but not written, as on a full disk.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_error_of_turso_names_the_database_that_was_to_be_made() {
        for part in 0..3 {
            let folder = folder(&format!("full-{part}"));
            let path = folder.join("crew.db");
            let unfinished = names(&folder.join("unfinished.db"));
            std::os::unix::fs::symlink("/dev/full", &unfinished[part]).unwrap();
            let said = make(&path, &[], &unfinished, &folder).await.unwrap_err();
            let expected = format!("storage error: cannot make {}: ", path.display());
            assert!(said.to_string().starts_with(&expected), "{part}: {said}");
            let _ = fs::remove_dir_all(&folder);
        }
    }

    #[tokio::test]
    async fn the_wait_for_another_program_ends_and_the_error_names_its_lock() {
        let folder = folder("stuck");
        let path = folder.join("crew.db");
        let lock_file = folder.join("crew.db.unfinished.lock");
        let held = lock(&path, &lock_file, 1).await.unwrap();
        let said = lock(&path, &lock_file, 3).await.unwrap_err();
        assert!(said.to_string().contains(lock_file.to_str().unwrap()));
        drop(held);
        lock(&path, &lock_file, 1).await.unwrap();
        let _ = fs::remove_dir_all(&folder);
    }
}
