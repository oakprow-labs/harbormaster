//! Makes a new MVCC database so that a start that is cut off leaves nothing under the
//! database's own name (ADR 0084).

use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::{Error, TursoStore};

/// About 10 seconds; making a database takes a few flushes to the disk.
const LOCK_ATTEMPTS: u32 = 1000;
const LOCK_PAUSE: Duration = Duration::from_millis(10);

/// The database at `path`, its WAL and its MVCC log, as Turso names them (ADR 0027).
pub(crate) fn files(path: &str) -> [PathBuf; 3] {
    [
        path.into(),
        format!("{path}-wal").into(),
        Path::new(path).with_extension("db-log"),
    ]
}

fn is_at_most(bytes: u64, file: &Path) -> bool {
    match fs::metadata(file) {
        Ok(metadata) => metadata.len() <= bytes,
        Err(e) => e.kind() == ErrorKind::NotFound,
    }
}

fn failed(path: &str, file: &Path, e: &io::Error) -> Error {
    Error::Backend(format!("cannot make {path}: {}: {e}", file.display()))
}

fn clear(files: &[PathBuf], path: &str) -> Result<(), Error> {
    for file in files {
        match fs::remove_file(file) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(failed(path, file, &e)),
            _ => {}
        }
    }
    Ok(())
}

/// Makes the database at `path` unless a file is there.
///
/// The lock file keeps two programs from working on the same unfinished files. It is
/// made first and removed last, so an existing database without one beside it needs
/// nothing cleared away.
pub(crate) async fn make_if_missing(path: &str) -> Result<(), Error> {
    let folder = match Path::new(path).parent() {
        Some(folder) if folder.as_os_str().is_empty() => Path::new("."),
        Some(folder) => folder,
        None => return Ok(()),
    };
    let lock_file = PathBuf::from(format!("{path}.unfinished.lock"));
    let nothing_to_do = Path::new(path).exists() && !lock_file.exists();
    // Turso names the missing folder in its own error.
    if nothing_to_do || !folder.is_dir() {
        return Ok(());
    }

    // The log's name replaces the extension, so `.unfinished` alone would give a
    // database without one the same log as its unfinished file.
    let unfinished = format!("{path}.unfinished.db");
    let _lock = lock(path, &lock_file, LOCK_ATTEMPTS).await?;
    clear(&files(&unfinished), path)?;
    let made = if Path::new(path).exists() {
        Ok(())
    } else {
        make(path, &unfinished, folder).await
    };
    let cleared = clear(&files(&unfinished), path);
    made?;
    cleared?;
    // Whoever still waits for this lock file finds the database and makes nothing.
    let _ = fs::remove_file(&lock_file);
    Ok(())
}

async fn lock(path: &str, lock_file: &Path, attempts: u32) -> Result<File, Error> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_file)
        .map_err(|e| failed(path, lock_file, &e))?;
    for _ in 0..attempts {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => tokio::time::sleep(LOCK_PAUSE).await,
            Err(TryLockError::Error(e)) => return Err(failed(path, lock_file, &e)),
        }
    }
    Err(Error::Backend(format!(
        "cannot make {path}: another program has been making it for too long; it holds {}",
        lock_file.display()
    )))
}

/// Makes a complete database at `unfinished`, then gives it the name `path`.
async fn make(path: &str, unfinished: &str, folder: &Path) -> Result<(), Error> {
    for log in &files(path)[1..] {
        if !is_at_most(0, log) {
            return Err(Error::Config(format!(
                "{path} does not exist, but {} is there and holds data. Put its database \
                 back, or move that file away if no other database uses it",
                log.display()
            )));
        }
    }

    let store = TursoStore::open(unfinished).await?;
    store.journal_mode_set("mvcc").await?;
    store.checkpoint().await?;
    drop(store);
    // Only the database file gets the new name, so nothing may be left in the logs.
    for log in &files(unfinished)[1..] {
        if !is_at_most(0, log) {
            return Err(Error::Backend(format!(
                "cannot make {path}: {} is not empty after a checkpoint",
                log.display()
            )));
        }
    }
    File::options()
        .write(true)
        .open(unfinished)
        .and_then(|file| file.sync_all())
        .map_err(|e| failed(path, Path::new(unfinished), &e))?;

    // A rename would replace a file that another program has made here in the meantime.
    match fs::hard_link(unfinished, path) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => {
            return Err(Error::Backend(format!(
                "cannot make {path}: a new MVCC database needs a file system with hard links: {e}"
            )));
        }
    }
    // Windows cannot open a folder as a file.
    if cfg!(unix) {
        File::open(folder)
            .and_then(|folder| folder.sync_all())
            .map_err(|e| failed(path, folder, &e))?;
    }
    Ok(())
}

/// Whether the database at `path`, which cannot be opened, is one that was cut off while
/// it was made in place and so holds nothing, as [`make`] now avoids. The first page is
/// the schema and the second is Turso's own table. The tables of a store would be on
/// later pages, or still in one of the logs.
pub(crate) fn holds_nothing(path: &str) -> bool {
    const PAGE: u64 = 4096;
    const LOG_HEADER: u64 = 56;
    const MVCC: u8 = 255;
    let [db, wal, log] = files(path);
    let mut header = [0; 32];
    let read = File::open(&db).and_then(|mut file| file.read_exact(&mut header));
    let pages = u32::from_be_bytes([header[28], header[29], header[30], header[31]]);
    read.is_ok()
        && header[18] == MVCC
        && pages <= 2
        && is_at_most(2 * PAGE, &db)
        && is_at_most(0, &wal)
        && is_at_most(LOG_HEADER, &log)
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
        let path = folder.join("crew.db").to_str().unwrap().to_owned();
        fs::write(&path, "made by another program").unwrap();
        make(&path, &format!("{path}.unfinished.db"), &folder)
            .await
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"made by another program");
        let _ = fs::remove_dir_all(&folder);
    }

    #[tokio::test]
    async fn a_hard_link_that_fails_for_another_reason_does_not_blame_the_file_system() {
        let folder = folder("no-link");
        let path = folder.join("missing/crew.db").to_str().unwrap().to_owned();
        let unfinished = folder.join("unfinished.db").to_str().unwrap().to_owned();
        let said = make(&path, &unfinished, &folder).await.unwrap_err();
        let said = said.to_string();
        assert!(said.contains("hard link"), "{said}");
        assert!(!said.contains("file system"), "{said}");
        let _ = fs::remove_dir_all(&folder);
    }

    #[tokio::test]
    async fn the_wait_for_another_program_ends_and_the_error_names_its_lock() {
        let folder = folder("stuck");
        let lock_file = folder.join("crew.db.unfinished.lock");
        let held = lock("crew.db", &lock_file, 1).await.unwrap();
        let said = lock("crew.db", &lock_file, 3).await.unwrap_err();
        assert!(said.to_string().contains(lock_file.to_str().unwrap()));
        drop(held);
        lock("crew.db", &lock_file, 1).await.unwrap();
        let _ = fs::remove_dir_all(&folder);
    }
}
