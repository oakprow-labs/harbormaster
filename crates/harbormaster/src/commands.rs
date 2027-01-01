//! The commands `harbormaster backup` and `harbormaster restore` (ADR 0063).

use std::error::Error;
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, ErrorKind, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewlog::{Db, RestoreRows, SnapshotRow, Store, connect};
use harbormaster::backup::{self, Counts, Reader, Summary};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

pub type Failure = Box<dyn Error>;

const CONNECT: Duration = Duration::from_secs(5);
/// How long the server may send nothing. It reads the whole board before the first line.
pub const SILENCE: Duration = Duration::from_secs(60);

/// Asks the server at `addr` for its board and writes it to `file`, which must not exist.
///
/// The file has another name until it is whole, on disk and checked, so a file called
/// `file` is a good backup wherever this stops.
pub async fn backup(addr: &str, file: &Path) -> Result<(), Failure> {
    backup_publishing(addr, file, publish).await
}

/// [`backup`], with the step that gives the file its name, so that a test can make it fail.
async fn backup_publishing(
    addr: &str,
    file: &Path,
    publish: impl FnOnce(&Path, &Path) -> Result<(), Failure>,
) -> Result<(), Failure> {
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
    let checked: Result<_, Failure> = async {
        fetch(addr, &mut out, &partial).await?;
        out.sync_all().map_err(|e| cannot_write(&partial, &e))?;
        check(&partial)
    }
    .await;
    drop(out);
    let summary = checked.inspect_err(|_| {
        let _ = fs::remove_file(&partial);
    })?;
    // `publish` removes the partial itself. After it, the name may belong to another backup.
    publish(&partial, file)?;
    let size = size(&summary.counts);
    say(&format!("backed up {size} to {}", file.display()));
    Ok(())
}

/// Puts the board in `file` in the empty database at `url`, after checking all of the file.
pub async fn restore(file: &Path, url: &str) -> Result<(), Failure> {
    let mut backup = Checked::open(file)?;
    if let Some(ahead) = seconds_ahead(backup.latest, now()) {
        warn(&format!(
            "one of two clocks is wrong: the backup has a time {ahead} seconds after the time \
             on this machine. Until then, each restore of this file gives the tasks the same \
             versions, and a claim from after one restore still counts after the next"
        ));
    }
    match TursoFile::named_by(url) {
        Some(target) => restore_to_turso_file(&mut backup, url, &target).await?,
        None => {
            fill(&mut backup, url).await?;
        }
    }
    say(&format!("restored {}", size(&backup.summary.counts)));
    Ok(())
}

/// A backup file that has been read once and found good.
struct Checked {
    summary: Summary,
    /// The latest time in it, as [`read_all`] gives it.
    latest: i64,
    rows: Rows,
}

/// The rows of a backup, as a restore reads them several times.
enum Rows {
    /// From the file, which is checked again each time.
    File(File, Box<Reader<BufReader<File>>>),
    /// All of them, if the file can be read only once, such as a pipe, or has them in
    /// another order than a restore needs. This program writes no such file.
    Memory { rows: Vec<SnapshotRow>, next: usize },
}

impl Checked {
    fn open(path: &Path) -> Result<Self, Failure> {
        let cannot = |e: io::Error| format!("cannot read {}: {e}", path.display());
        let file = File::open(path).map_err(cannot)?;
        if file.metadata().map_err(cannot)?.is_file() {
            let mut reader = from_start(&file)?;
            let (mut last, mut in_order) = (None::<SnapshotRow>, true);
            let latest = read_all(&mut reader, |row| {
                in_order &= last.take().is_none_or(|last| last.order(&row).is_le());
                last = Some(row);
            })?;
            if in_order {
                return Ok(Self {
                    summary: reader.summary(),
                    latest,
                    rows: Rows::File(file, Box::new(reader)),
                });
            }
            (&file).rewind().map_err(cannot)?;
        }
        let mut reader = Reader::new(BufReader::new(file))?;
        let mut rows = Vec::new();
        let latest = read_all(&mut reader, |row| rows.push(row))?;
        rows.sort_by(SnapshotRow::order);
        Ok(Self {
            summary: reader.summary(),
            latest,
            rows: Rows::Memory { rows, next: 0 },
        })
    }
}

fn from_start(mut file: &File) -> Result<Reader<BufReader<File>>, backup::Error> {
    file.rewind()?;
    Reader::new(BufReader::new(file.try_clone()?))
}

/// Gives every row to `each` and the latest time in the backup to the caller. After a
/// restore the version of a task is a time too, and `Store::restore_rows` adds one to it if
/// the task is not done.
fn read_all(
    reader: &mut Reader<impl BufRead>,
    mut each: impl FnMut(SnapshotRow),
) -> Result<i64, backup::Error> {
    let mut latest = reader.summary().taken_at;
    while let Some(row) = reader.next_row()? {
        if let SnapshotRow::Task { task, .. } = &row
            && task.state != "done"
        {
            latest = latest.max((task.version + 1) / 1000);
        }
        each(row);
    }
    Ok(latest)
}

impl RestoreRows for Checked {
    fn next_row(&mut self) -> Result<Option<SnapshotRow>, String> {
        match &mut self.rows {
            Rows::File(_, reader) => reader.next_row().map_err(|e| e.to_string()),
            Rows::Memory { rows, next } => {
                *next += 1;
                Ok(rows.get(*next - 1).cloned())
            }
        }
    }

    fn rewind(&mut self) -> Result<(), String> {
        match &mut self.rows {
            Rows::File(file, reader) => {
                **reader = from_start(file).map_err(|e| e.to_string())?;
            }
            Rows::Memory { next, .. } => *next = 0,
        }
        Ok(())
    }
}

/// How many seconds this clock is behind the latest time in the backup, if it is.
fn seconds_ahead(latest: i64, now: i64) -> Option<i64> {
    (latest > now).then(|| latest - now)
}

async fn fill(backup: &mut Checked, url: &str) -> Result<Db, Failure> {
    let db = connect(url).await?;
    // The server that made the file may have a clock that is ahead of this one.
    let now = now().max(backup.summary.taken_at);
    db.restore_rows(backup, now).await?;
    Ok(db)
}

/// A new file is built under another name, because Turso cannot open one that it was
/// stopped from making.
async fn restore_to_turso_file(
    backup: &mut Checked,
    url: &str,
    target: &TursoFile<'_>,
) -> Result<(), Failure> {
    if target.path.is_empty() {
        return Err(format!("{url:?} has no database path").into());
    }
    let link = Path::new(target.path);
    let database = &behind_links(link);
    let Ok(there) = fs::metadata(database) else {
        check_no_old_log(link, database)?;
        let building = Building::start(database)?;
        let built = building.file();
        let db = fill(backup, &target.url_of(&built)).await?;
        let Db::Turso(store) = &db else {
            return Err(format!("{url:?} is not a Turso database").into());
        };
        store.checkpoint().await?;
        drop(db);
        finish(&built)?;
        return publish(&built, database);
    };
    if there.is_dir() {
        return Err(format!("{url:?} names a directory, not a database file").into());
    }
    if there.is_file() && there.len() == 0 {
        return Err(format!(
            "{} is an empty file and not a database; remove it first",
            link.display()
        )
        .into());
    }
    if building_dir(database).exists() {
        drop(Building::start(database)?);
    }
    if let Db::Turso(store) = fill(backup, url).await?
        && let Err(e) = store.checkpoint().await
    {
        warn(&format!(
            "the board is restored, but a checkpoint failed: {e}"
        ));
    }
    Ok(())
}

/// Where the database at `path` lies, or will lie: `path`, or what it leads to as a link.
/// A copy of the function in crewlog's `new_mvcc.rs`, which does not export it: the two
/// must match.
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

/// Makes sure that the database at `built`, which nobody has open, is whole without its
/// logs and is on disk.
fn finish(built: &Path) -> Result<(), Failure> {
    for log in logs(built) {
        if fs::metadata(&log).is_ok_and(|m| m.len() > 0) {
            return Err(format!("{} still has rows after a checkpoint", log.display()).into());
        }
    }
    OpenOptions::new()
        .write(true)
        .open(built)
        .and_then(|f| f.sync_all())
        .map_err(|e| cannot_write(built, &e).into())
}

/// The file that a Turso URL names.
struct TursoFile<'a> {
    scheme: &'a str,
    path: &'a str,
    /// Empty, or from the `?` on.
    option: &'a str,
}

impl<'a> TursoFile<'a> {
    /// `None` for Postgres and for a database in memory.
    fn named_by(url: &'a str) -> Option<Self> {
        let (scheme @ ("turso" | "sqlite"), rest) = url.split_once("://")? else {
            return None;
        };
        let (path, option) = rest.split_at(rest.rfind('?').unwrap_or(rest.len()));
        (path != ":memory:").then_some(Self {
            scheme,
            path,
            option,
        })
    }

    /// The URL of another file, with the same option.
    fn url_of(&self, file: &Path) -> String {
        format!("{}://{}{}", self.scheme, file.display(), self.option)
    }
}

fn building_dir(path: &Path) -> PathBuf {
    with_ending(path, ".restoring")
}

/// The directory in which the database `<path>` is built, `<path>.restoring`. It goes away
/// with this value; after a kill it stays, and the next restore clears it.
struct Building {
    dir: PathBuf,
    /// Held by the restore that uses the directory.
    _lock: File,
}

impl Building {
    fn start(path: &Path) -> Result<Self, Failure> {
        let dir = building_dir(path);
        let cannot = |e: io::Error| cannot_write(&dir, &e);
        match make_private_dir(&dir) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(cannot(e).into()),
            _ => {}
        }
        if !fs::symlink_metadata(&dir).map_err(cannot)?.is_dir() {
            let dir = dir.display();
            return Err(format!("{dir} is a link or a file; move it away first").into());
        }
        let lock = dir.join("lock");
        // Opening follows a link, and would make a file where it leads to none.
        if lock.is_symlink() {
            let lock = lock.display();
            return Err(format!("{lock} is a link; move it away first").into());
        }
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(false);
        let lock = options.open(lock).map_err(cannot)?;
        Self::with_lock(path, lock)
    }

    /// `lock` is the open lock file, which this locks.
    fn with_lock(path: &Path, lock: File) -> Result<Self, Failure> {
        let dir = building_dir(path);
        let cannot = |e: io::Error| cannot_write(&dir, &e);
        let running = || format!("another restore into {} is running", path.display());
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => running(),
            TryLockError::Error(e) => cannot(e),
        })?;
        // The last restore may have removed the file after it was opened here, and another
        // may have made a new one since.
        if !is_named(&lock, &dir.join("lock")).map_err(cannot)? {
            return Err(running().into());
        }
        let building = Self {
            dir: dir.clone(),
            _lock: lock,
        };
        building.clear().map_err(cannot)?;
        Ok(building)
    }

    fn file(&self) -> PathBuf {
        self.dir.join("board.db")
    }

    fn clear(&self) -> io::Result<()> {
        let file = self.file();
        // `open_mvcc` makes a database under these names first (ADR 0084).
        let unfinished = with_ending(&file, ".unfinished.db");
        let parts = logs(&file).into_iter().chain(logs(&unfinished)).chain([
            with_ending(&file, ".unfinished.lock"),
            unfinished,
            file,
        ]);
        for part in parts {
            match fs::remove_file(part) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }
}

impl Drop for Building {
    fn drop(&mut self) {
        let _ = self.clear();
        let _ = fs::remove_file(self.dir.join("lock"));
        let _ = fs::remove_dir(&self.dir);
    }
}

/// Whether `file` is what `path` names now.
#[cfg(unix)]
fn is_named(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;

    let file = file.metadata()?;
    match fs::metadata(path) {
        Ok(named) => Ok((named.dev(), named.ino()) == (file.dev(), file.ino())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// The standard library cannot compare two files here, so this only finds a removed one.
#[cfg(not(unix))]
fn is_named(_file: &File, path: &Path) -> io::Result<bool> {
    path.try_exists()
}

fn make_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

pub fn say(text: &str) {
    let _ = writeln!(io::stdout(), "{text}");
}

/// Writes `text`, which is what the command was asked for, so that a script does not take one
/// that was cut off for the whole. A reader that has seen enough is no error.
pub fn print(what: &str, text: &str) -> Result<(), Failure> {
    let mut out = io::stdout();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => {
            Err(format!("cannot write {what}: {e}").into())
        }
        _ => Ok(()),
    }
}

pub fn warn(text: &str) {
    let _ = writeln!(io::stderr(), "harbormaster: {text}");
}

fn size(counts: &Counts) -> String {
    let rows = format!("{} tasks and {} notes", counts.tasks, counts.notes);
    [
        (counts.repo_limits, "repo limit"),
        (counts.failures, "failure"),
        (counts.failure_events, "failure event"),
        (counts.lessons, "lesson"),
    ]
    .into_iter()
    .fold(rows, |said, (count, what)| match count {
        0 => said,
        1 => format!("{said}, and 1 {what}"),
        _ => format!("{said}, and {count} {what}s"),
    })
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

/// Checks all of a backup and keeps none of its rows.
fn read(file: &Path) -> Result<Summary, Failure> {
    let input = File::open(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let mut reader = Reader::new(BufReader::new(input))?;
    read_all(&mut reader, drop)?;
    Ok(reader.summary())
}

pub async fn reach(addr: &str) -> Result<TcpStream, Failure> {
    timeout(CONNECT, TcpStream::connect(addr))
        .await
        .map_err(|_| "no answer".to_owned())
        .and_then(|c| c.map_err(|e| e.to_string()))
        .map_err(|e| format!("cannot reach {addr}: {e}").into())
}

pub fn silent() -> Failure {
    format!("the server sent nothing for {} seconds", SILENCE.as_secs()).into()
}

pub fn broke(e: &io::Error) -> Failure {
    format!("the connection to the server broke: {e}").into()
}

/// Copies the server's reply to `out` until the server closes the connection, which it
/// does because nothing more is asked.
async fn fetch(addr: &str, out: &mut File, partial: &Path) -> Result<(), Failure> {
    let mut socket = reach(addr).await?;
    socket
        .write_all(b"{\"op\":\"backup\"}\n")
        .await
        .map_err(|e| broke(&e))?;
    socket.shutdown().await.map_err(|e| broke(&e))?;
    let mut reply = tokio::io::BufReader::with_capacity(1 << 16, socket);
    let mut any = false;
    loop {
        let chunk = timeout(SILENCE, reply.fill_buf())
            .await
            .map_err(|_| silent())?
            .map_err(|e| broke(&e))?;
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
fn check(partial: &Path) -> Result<Summary, Failure> {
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

/// Gives the finished file its name. A rename replaces a file that is there, so it is
/// only used where the file system has no hard links, straight after another look.
fn publish(partial: &Path, file: &Path) -> Result<(), Failure> {
    match fs::hard_link(partial, file) {
        Ok(()) => {
            let _ = fs::remove_file(partial);
        }
        Err(_) if file.symlink_metadata().is_ok() => {
            let _ = fs::remove_file(partial);
            return Err(exists(file));
        }
        Err(_) => {
            if let Err(e) = fs::rename(partial, file) {
                let _ = fs::remove_file(partial);
                return Err(cannot_write(file, &e).into());
            }
        }
    }
    #[cfg(unix)]
    {
        let dir = match file.parent() {
            Some(dir) if dir != Path::new("") => dir,
            _ => Path::new("."),
        };
        File::open(dir).and_then(|d| d.sync_all()).map_err(|e| {
            format!(
                "{} is whole, but its directory could not be synced: {e}; a power loss could \
                 still remove the file",
                file.display()
            )
        })?;
    }
    Ok(())
}

/// The files in which Turso keeps changes that are not in the database `path` yet.
fn logs(path: &Path) -> [PathBuf; 2] {
    [with_ending(path, "-wal"), path.with_extension("db-log")]
}

/// A new Turso file must not lie beside the log of an old one: Turso could take in the
/// old one's changes. A link to a missing database puts its log beside the database it
/// leads to, but its WAL beside the link (ADR 0084).
fn check_no_old_log(link: &Path, database: &Path) -> Result<(), Failure> {
    let beside_link = with_ending(link, "-wal");
    for old in logs(database).into_iter().chain([beside_link]) {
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

#[cfg(test)]
mod tests {
    use crewlog::{Snapshot, Task};

    use super::*;

    const NOW: i64 = 1_800_000_000;

    /// What `seconds_ahead` says at `NOW` about a backup with one task.
    fn ahead(taken_at: i64, state: &str, version: i64) -> Option<i64> {
        let mut task = Task::new("t", "work");
        task.state = state.into();
        task.version = version;
        let mut board = Snapshot::default();
        board.tasks.push(task);
        let file: String = backup::lines(&board, taken_at)
            .map(Result::unwrap)
            .collect();
        let mut reader = Reader::new(file.as_bytes()).unwrap();
        seconds_ahead(read_all(&mut reader, drop).unwrap(), NOW)
    }

    #[test]
    fn a_backup_from_the_next_second_is_ahead() {
        for (taken_at, seconds) in [(NOW - 1, None), (NOW, None), (NOW + 1, Some(1))] {
            assert_eq!(ahead(taken_at, "open", 0), seconds, "{taken_at}");
        }
    }

    /// A restore adds one to such a version, so from 999 on it reaches the next second.
    #[test]
    fn a_version_is_ahead_if_the_next_second_gives_the_same_again() {
        for (after, seconds) in [
            (998, None),
            (999, Some(1)),
            (1000, Some(1)),
            (1998, Some(1)),
            (1999, Some(2)),
        ] {
            let version = NOW * 1000 + after;
            for state in ["open", "claimed", "failed", "cancelled"] {
                assert_eq!(ahead(5, state, version), seconds, "{state} {after}");
            }
            assert_eq!(ahead(5, "done", version), None, "{after}");
        }
    }

    /// Once `publish` has run, the name of the partial may belong to another backup.
    #[tokio::test]
    async fn a_failed_publish_leaves_the_partial_name_alone() {
        use tokio::io::BufReader;
        use tokio::net::TcpListener;

        let dir = std::env::temp_dir().join(format!("hm_publish_fails_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("board");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            socket.read_line(&mut String::new()).await.unwrap();
            for line in backup::lines(&Snapshot::default(), 5) {
                socket.write_all(line.unwrap().as_bytes()).await.unwrap();
            }
        });

        let result = backup_publishing(&addr, &file, |partial, _| {
            fs::remove_file(partial).unwrap();
            fs::write(partial, "another backup").unwrap();
            Err("cannot publish".into())
        })
        .await;
        server.await.unwrap();

        assert_eq!(result.unwrap_err().to_string(), "cannot publish");
        assert_eq!(
            fs::read(with_ending(&file, ".partial")).unwrap(),
            b"another backup"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A restore can open the lock file just before the one that has it ends and removes it.
    #[cfg(unix)]
    #[test]
    fn a_lock_file_that_was_removed_is_no_lock() {
        let dir = std::env::temp_dir().join(format!("hm_old_lock_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("crew.db");
        let first = Building::start(&path).unwrap();
        let open = || File::open(building_dir(&path).join("lock")).unwrap();
        let old = [open(), open()];
        drop(first);
        let [before, after] = old;
        assert!(Building::with_lock(&path, before).is_err());

        let next = Building::start(&path).unwrap();
        fs::write(next.file(), "mine").unwrap();
        let error = Building::with_lock(&path, after).err().unwrap();
        assert!(error.to_string().contains("another restore"), "{error}");
        assert_eq!(fs::read(next.file()).unwrap(), b"mine");
        drop(next);
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn finish_refuses_a_log_with_rows() {
        let dir = std::env::temp_dir().join(format!("hm_finish_log_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let built = dir.join("board.db");
        for log in [with_ending(&built, "-wal"), built.with_extension("db-log")] {
            let _ = fs::remove_file(&log);
            fs::write(&built, "db").unwrap();
            fs::write(&log, "x").unwrap();
            let error = finish(&built).unwrap_err().to_string();
            assert!(
                error.contains("still has rows after a checkpoint"),
                "{}: {error}",
                log.display()
            );
            assert!(error.contains(&log.display().to_string()), "{error}");
            fs::remove_file(&log).unwrap();
        }
        for log in [with_ending(&built, "-wal"), built.with_extension("db-log")] {
            fs::write(&log, "").unwrap();
        }
        finish(&built).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finish_refuses_a_missing_database_file() {
        let path = std::env::temp_dir().join(format!("hm_finish_missing_{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let error = finish(&path).unwrap_err().to_string();
        assert!(error.contains("cannot write"), "{error}");
    }
}
