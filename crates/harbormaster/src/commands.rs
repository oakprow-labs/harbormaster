//! The commands `harbormaster backup` and `harbormaster restore` (ADR 0063).

use std::error::Error;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewlog::{Db, Snapshot, Store, connect};
use harbormaster::backup::{self, Backup};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

type Failure = Box<dyn Error>;

const CONNECT: Duration = Duration::from_secs(5);
/// How long the server may send nothing. It reads the whole board before the first line.
const SILENCE: Duration = Duration::from_secs(60);

/// Asks the server at `addr` for its board and writes it to `file`, which must not exist.
///
/// The file has another name until it is whole, on disk and checked, so a file called
/// `file` is a good backup wherever this stops.
pub async fn backup(addr: &str, file: &Path) -> Result<(), Failure> {
    if file.symlink_metadata().is_ok() {
        return Err(exists(file));
    }
    let partial = with_ending(file, ".partial");
    let mut out = create(&partial).map_err(|e| match e.kind() {
        ErrorKind::AlreadyExists => format!(
            "{} is in the way: another backup is writing it, or one was stopped; if none is \
             running, remove it",
            partial.display()
        ),
        _ => cannot_write(&partial, &e),
    })?;
    let result: Result<_, Failure> = async {
        fetch(addr, &mut out, &partial).await?;
        out.sync_all().map_err(|e| cannot_write(&partial, &e))?;
        let board = check(&partial)?;
        publish(&partial, file)?;
        Ok(board)
    }
    .await;
    drop(out);
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    let board = result?.snapshot;
    say(&format!("backed up {} to {}", size(&board), file.display()));
    Ok(())
}

/// Puts the board in `file` in the empty database at `url`, after checking all of the file.
pub async fn restore(file: &Path, url: &str) -> Result<(), Failure> {
    let backup = read(file)?;
    check_no_old_log(url)?;
    let db = connect(url).await?;
    db.hold().await?;
    // The server that made the file may have a clock that is ahead of this one.
    let now = now().max(backup.taken_at);
    db.restore(&backup.snapshot, now).await?;
    if let Db::Turso(store) = &db
        && let Err(e) = store.checkpoint().await
    {
        eprintln!("harbormaster: the board is restored, but a checkpoint failed: {e}");
    }
    say(&format!("restored {}", size(&backup.snapshot)));
    Ok(())
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn say(text: &str) {
    let _ = writeln!(io::stdout(), "{text}");
}

fn size(board: &Snapshot) -> String {
    format!(
        "{} tasks and {} notes",
        board.tasks.len(),
        board.notes.len()
    )
}

fn exists(file: &Path) -> Failure {
    format!("{} already exists and is not overwritten", file.display()).into()
}

fn cannot_write(file: &Path, e: &io::Error) -> String {
    format!("cannot write {}: {e}", file.display())
}

fn with_ending(file: &Path, ending: &str) -> PathBuf {
    let mut name = OsString::from(file);
    name.push(ending);
    name.into()
}

/// A new file that only its owner can read: it holds every note and brief.
fn create(file: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(file)
}

fn read(file: &Path) -> Result<Backup, Failure> {
    let input = File::open(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    Ok(backup::read(BufReader::new(input))?)
}

/// Copies the server's reply to `out` until the server closes the connection, which it
/// does because nothing more is asked.
async fn fetch(addr: &str, out: &mut File, partial: &Path) -> Result<(), Failure> {
    let mut socket = timeout(CONNECT, TcpStream::connect(addr))
        .await
        .map_err(|_| "no answer".to_owned())
        .and_then(|c| c.map_err(|e| e.to_string()))
        .map_err(|e| format!("cannot reach {addr}: {e}"))?;
    socket.write_all(b"{\"op\":\"backup\"}\n").await?;
    socket.shutdown().await?;
    let mut reply = tokio::io::BufReader::with_capacity(1 << 16, socket);
    let mut any = false;
    loop {
        let chunk = timeout(SILENCE, reply.fill_buf())
            .await
            .map_err(|_| format!("the server sent nothing for {} seconds", SILENCE.as_secs()))?
            .map_err(|e| format!("the connection to the server broke: {e}"))?;
        if chunk.is_empty() {
            break;
        }
        any = true;
        out.write_all(chunk)
            .map_err(|e| cannot_write(partial, &e))?;
        let read = chunk.len();
        reply.consume(read);
    }
    if any {
        Ok(())
    } else {
        Err("the server closed the connection without an answer".into())
    }
}

/// Reads back what was written. If that is an error from the server, gives its text.
fn check(partial: &Path) -> Result<Backup, Failure> {
    read(partial).map_err(|e| {
        let refusal = File::open(partial)
            .ok()
            .and_then(|f| serde_json::from_reader::<_, serde_json::Value>(f).ok())
            .and_then(|reply| Some(reply.get("error")?.as_str()?.to_owned()));
        match refusal {
            Some(text) => format!("the server refused: {text}").into(),
            None => e,
        }
    })
}

/// Gives the finished file its name. A rename would replace a file that came since the
/// first check, so it is only used where the file system has no hard links.
fn publish(partial: &Path, file: &Path) -> Result<(), Failure> {
    match fs::hard_link(partial, file) {
        Ok(()) => {
            let _ = fs::remove_file(partial);
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Err(exists(file)),
        Err(_) => fs::rename(partial, file).map_err(|e| cannot_write(file, &e))?,
    }
    #[cfg(unix)]
    {
        let dir = match file.parent() {
            Some(dir) if dir != Path::new("") => dir,
            _ => Path::new("."),
        };
        File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| cannot_write(file, &e))?;
    }
    Ok(())
}

/// A new Turso file must not lie beside the log of an old one: Turso could take in the
/// old one's changes.
fn check_no_old_log(url: &str) -> Result<(), Failure> {
    let Some(("turso" | "sqlite", rest)) = url.split_once("://") else {
        return Ok(());
    };
    let path = Path::new(rest.rsplit_once('?').map_or(rest, |(path, _)| path));
    if path.exists() {
        return Ok(());
    }
    for old in [with_ending(path, "-wal"), path.with_extension("db-log")] {
        if old.exists() {
            return Err(format!(
                "{} is left from another database; move it away first",
                old.display()
            )
            .into());
        }
    }
    Ok(())
}
