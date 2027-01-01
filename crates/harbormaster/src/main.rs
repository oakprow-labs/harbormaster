mod client;
mod commands;
mod hint;
mod import;
mod lesson;
mod reject;
mod report;
mod repos;
#[cfg(unix)]
mod signal_mask;

use std::error::Error;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crewlog::{Db, Store, connect};
use harbormaster::{Access, Server, WriterQueue, lessons};

const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
const USAGE: &str = "usage: harbormaster <database-url> <127.0.0.1:port>
       harbormaster backup <127.0.0.1:port> <new-file>
       harbormaster restore <file> <database-url>
       harbormaster set-repo-limit <127.0.0.1:port> <repo> <number|none>
       harbormaster list-repos <127.0.0.1:port>
       harbormaster approve-lesson <127.0.0.1:port> <lesson-id>
       harbormaster import-plan <127.0.0.1:port>
       harbormaster reject-result <127.0.0.1:port> <task> <summary>
       harbormaster --version
       harbormaster --help";

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let words: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let words: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
    // File arguments may be any bytes the OS accepts; everything else must be UTF-8.
    let text = |at: usize| args[at].to_str().unwrap_or_else(|| exit_with_usage());
    match words[..] {
        ["--version"] => print(concat!("harbormaster ", env!("CARGO_PKG_VERSION"))),
        ["--help"] => print(USAGE),
        ["backup", _, _] => block_on(commands::backup(text(1), Path::new(&args[2]))),
        ["restore", _, _] => block_on(commands::restore(Path::new(&args[1]), text(2))),
        ["set-repo-limit", _, _, _] => {
            let (addr, repo, limit) = (text(1), text(2), text(3));
            match repos::limit(limit) {
                Ok(limit) => block_on(repos::set_limit(addr, repo, limit)),
                Err(e) => {
                    commands::warn(&e);
                    exit_with_usage()
                }
            }
        }
        ["list-repos", _] => block_on(repos::list(text(1))),
        ["approve-lesson", _, _] => block_on(lesson::approve(text(1), text(2))),
        ["import-plan", _] => block_on(import::run(text(1))),
        ["reject-result", _, _, _] => block_on(reject::result(text(1), text(2), text(3))),
        [
            "backup" | "restore" | "set-repo-limit" | "list-repos" | "approve-lesson"
            | "import-plan" | "reject-result",
            ..,
        ]
        | []
        | [_]
        | [_, _, _, ..] => exit_with_usage(),
        [_, _] => {
            let (url, addr) = (text(0), text(1));
            // The runtime starts threads, and each of them must hold the signals back too.
            #[cfg(unix)]
            signal_mask::block().unwrap_or_else(|e| fail(&e));
            block_on(async { Ok(run(url, addr).await?) });
        }
    }
}

/// To standard output. A reader that has gone, as `head` does, is no failure.
fn print(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn exit_with_usage() -> ! {
    let _ = writeln!(std::io::stderr(), "{USAGE}");
    std::process::exit(2);
}

fn block_on(work: impl Future<Output = Result<(), Box<dyn Error>>>) {
    let runtime = tokio::runtime::Runtime::new().unwrap_or_else(|e| fail(&e));
    runtime.block_on(async {
        if let Err(e) = work.await {
            // Dropping the runtime first would wait for its blocking threads.
            fail(&*e);
        }
    });
}

fn fail(e: &dyn Error) -> ! {
    let _ = writeln!(std::io::stderr(), "harbormaster: {e}");
    std::process::exit(1);
}

fn checkpoint_interval() -> Duration {
    let secs = std::env::var("HARBORMASTER_CHECKPOINT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|s| *s > 0)
        .unwrap_or(60);
    Duration::from_secs(secs)
}

/// Peers allowed to connect: `HARBORMASTER_ALLOW`, a comma-separated list of
/// private CIDR ranges. Unset means everyone who can reach the listener,
/// which only loopback permits.
fn allowed_peers() -> Result<Access, crewlog::Error> {
    let mut access = Access::default();
    if let Ok(list) = std::env::var("HARBORMASTER_ALLOW") {
        for cidr in list.split(',').map(str::trim).filter(|c| !c.is_empty()) {
            access = access.allow(cidr)?;
        }
    }
    Ok(access)
}

/// The file of approved lessons: `HARBORMASTER_LESSONS`. Unset or empty means that no lesson
/// is shown. One that cannot be used does not stop the server, which reads it each time.
fn lessons_file() -> Option<PathBuf> {
    let file = std::env::var_os("HARBORMASTER_LESSONS").filter(|file| !file.is_empty())?;
    let file = PathBuf::from(file);
    if let Err(e) = lessons::read(&file) {
        let _ = writeln!(
            std::io::stderr(),
            "harbormaster: no lesson will be shown until {} can be used: {e}",
            file.display()
        );
    }
    Some(file)
}

/// The part of the start that can take long: a database that does not answer,
/// a lock that is held, an upgrade. It has a thread of its own, because Turso
/// opens its file with calls that block, and a stop must not wait for them.
async fn open(url: &str) -> Result<(Db, String), crewlog::Error> {
    let url = url.to_owned();
    let runtime = tokio::runtime::Handle::current();
    let opened = tokio::task::spawn_blocking(move || {
        runtime.block_on(async {
            let db = connect(&url).await?;
            db.hold().await?;
            let place = match &db {
                Db::Turso(_) => report::turso_place(&url),
                Db::Postgres(store) => format!("in {}", store.location().await?),
            };
            // Before the upgrade, which makes the tables of a new board.
            let found = db.count_board(report::COUNT_TO + 1).await?;
            db.migrate().await?;
            Ok((db, report::board(&place, found)))
        })
    });
    opened
        .await
        .map_err(|e| crewlog::Error::Backend(e.to_string()))?
}

async fn run(url: &str, addr: &str) -> Result<(), crewlog::Error> {
    let mut stop = std::pin::pin!(stop_signal()?);
    // Read and checked before the port is taken.
    let (lessons, access) = (lessons_file(), allowed_peers()?);
    let start = async {
        // First, so that a busy port leaves no new files behind.
        let port = Server::reserve(addr, access).await?;
        let (db, board) = open(url).await?;
        Ok::<_, crewlog::Error>((port, db, board))
    };
    let (port, db, board) = tokio::select! {
        started = start => started?,
        // A return would wait for the thread that opens the database.
        () = &mut stop => std::process::exit(0),
    };
    let _ = writeln!(std::io::stderr(), "{board}");
    let db = Arc::new(db);
    let checkpoints = Db::checkpoint_every_with(&db, checkpoint_interval(), |e| {
        let _ = writeln!(std::io::stderr(), "harbormaster: checkpoint failed: {e}");
    });
    let queue = WriterQueue::new(Arc::clone(&db));
    let writer = queue.clone();
    let server = port.listen(queue)?.with_lessons_file(lessons);
    let _ = writeln!(
        std::io::stderr(),
        "harbormaster listening on {}",
        server.local_addr()
    );
    let writer_stopped = {
        let mut serving = std::pin::pin!(server.serve());
        tokio::select! {
            biased;
            () = writer.stopped() => {
                // Sends the last replies. A signal must not turn this failure into a clean exit.
                serving.await;
                true
            }
            () = &mut serving => true,
            () = stop => false,
        }
    };
    if writer_stopped {
        return Err(crewlog::Error::Backend("the writer task stopped".into()));
    }
    drop((checkpoints, writer));
    drain(&db).await;
    if let Db::Turso(store) = &*db {
        store.checkpoint().await?;
    }
    Ok(())
}

/// Registers for SIGINT and SIGTERM now; the future resolves on the first one, also on one
/// that `signal_mask::block` held back.
#[cfg(unix)]
fn stop_signal() -> Result<impl Future<Output = ()>, crewlog::Error> {
    use tokio::signal::unix::{SignalKind, signal};

    let failed = |e: std::io::Error| crewlog::Error::Backend(e.to_string());
    let mut interrupt = signal(SignalKind::interrupt()).map_err(failed)?;
    let mut terminate = signal(SignalKind::terminate()).map_err(failed)?;
    signal_mask::unblock().map_err(failed)?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
}

/// Registers for Ctrl+C and Ctrl+Break now; the future resolves on the first one.
#[cfg(windows)]
fn stop_signal() -> Result<impl Future<Output = ()>, crewlog::Error> {
    use tokio::signal::windows::{ctrl_break, ctrl_c};

    let failed = |e: std::io::Error| crewlog::Error::Backend(e.to_string());
    let mut interrupt = ctrl_c().map_err(failed)?;
    let mut break_key = ctrl_break().map_err(failed)?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = break_key.recv() => {}
        }
        // With no listener left, tokio lets Windows end the process on the next key press.
        std::mem::forget((interrupt, break_key));
    })
}

/// Waits until the connections and the writer task have let go of the
/// database, which means every queued write has finished.
async fn drain(db: &Arc<Db>) {
    let released = async {
        while Arc::strong_count(db) > 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    if tokio::time::timeout(DRAIN_TIMEOUT, released).await.is_err() {
        let _ = writeln!(
            std::io::stderr(),
            "harbormaster: connections still open after {DRAIN_TIMEOUT:?}, stopping anyway"
        );
    }
}
