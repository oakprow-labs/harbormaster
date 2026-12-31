//! A backup between the database and the client (ADR 0197). It waits in a temporary file,
//! so that it is not in memory and a slow client keeps no transaction open.

use std::env::temp_dir;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, ErrorKind, Read, Seek, Write};
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use crewlog::{Error, SnapshotRow, Store};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::oneshot;

use crate::backup;

/// How much is read from the file and sent at once, in bytes.
const PIECE: usize = 64 * 1024;

/// A whole backup in a file that has no name, or that goes away when it is closed.
pub(crate) struct Spool(File);

struct Lines {
    file: BufWriter<File>,
    writer: backup::Writer,
}

impl Lines {
    fn start(taken_at: i64) -> io::Result<Self> {
        let (writer, first) = backup::Writer::start(taken_at)?;
        let mut file = BufWriter::with_capacity(PIECE, nameless(&temp_dir())?);
        file.write_all(first.as_bytes())?;
        Ok(Self { file, writer })
    }

    fn row(&mut self, row: SnapshotRow) -> io::Result<()> {
        self.file.write_all(self.writer.row(row)?.as_bytes())
    }

    fn end(&mut self) -> io::Result<File> {
        self.file.write_all(self.writer.end()?.as_bytes())?;
        self.file.flush()?;
        let mut file = self.file.get_ref().try_clone()?;
        file.rewind()?;
        Ok(file)
    }
}

impl Spool {
    /// Writes the board of `store` to a file as fast as both go. `taken_at` is the time.
    pub(crate) async fn fill(store: &impl Store, taken_at: i64) -> Result<Self, Error> {
        let lines = aside(move || Lines::start(taken_at)).await;
        let lines = Arc::new(Mutex::new(lines.map_err(cannot_write)?));
        let rows = Arc::clone(&lines);
        let take = move |row| lock(&rows).row(row).map_err(cannot_write);
        store.snapshot_rows(take).await?;
        let file = aside(move || lock(&lines).end()).await;
        file.map(Self).map_err(cannot_write)
    }

    /// Sends the file. Others have their turn between two pieces.
    pub(crate) async fn send(self, write: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        let mut file = self.0;
        loop {
            let (rest, piece) = aside(move || {
                let mut piece = Vec::with_capacity(PIECE);
                (&mut file).take(PIECE as u64).read_to_end(&mut piece)?;
                Ok((file, piece))
            })
            .await?;
            if piece.is_empty() {
                return Ok(());
            }
            write.write_all(&piece).await?;
            file = rest;
        }
    }
}

/// Runs `work` on a thread where a slow disk holds up nobody else. If the system gives no
/// thread, it runs here, as a long read of the store does (ADR 0089). `spawn_blocking` panics
/// then.
async fn aside<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let (answer, answered) = oneshot::channel();
    // Shared, because a thread that does not start takes its closure with it.
    let job = Arc::new(Mutex::new(Some(move || drop(answer.send(work())))));
    let there = Arc::clone(&job);
    if thread::Builder::new()
        .spawn(move || run_once(&there))
        .is_err()
    {
        run_once(&job);
    }
    answered.await.map_err(io::Error::other)?
}

fn run_once(job: &Mutex<Option<impl FnOnce()>>) {
    // Not under the lock while it runs.
    let job = lock(job).take();
    if let Some(job) = job {
        job();
    }
}

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn cannot_write(e: io::Error) -> Error {
    let dir = temp_dir();
    Error::Backend(format!("cannot write the backup in {}: {e}", dir.display()))
}

/// A new file in `dir` that only its owner can read and that nobody finds later: it holds
/// every note and brief.
fn nameless(dir: &Path) -> io::Result<File> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let time = since.map_or(0, |d| d.as_nanos());
    let mut tries = 0;
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("harbormaster-{}-{time}-{n}", process::id()));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        // FILE_FLAG_DELETE_ON_CLOSE: Windows does not remove the name of an open file.
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0400_0000);
        match options.open(&path) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists && tries < 16 => tries += 1,
            Err(e) => return Err(e),
            Ok(file) => {
                #[cfg(not(windows))]
                std::fs::remove_file(&path)?;
                return Ok(file);
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// It holds the whole board.
    #[test]
    fn only_the_owner_can_read_the_temporary_file() {
        let file = nameless(&temp_dir()).unwrap();
        let mode = file.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
