mod address;
mod commands;
mod hello;
mod hint;
mod repos;
#[cfg(unix)]
mod signal_mask;
mod token_file;

use std::error::Error;
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crewlog::{Db, Store, connect};
use harbormaster::{Access, Server, Tokens, WriterQueue};

const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
const USAGE: &str = "usage: harbormaster <database-url> <127.0.0.1:port>
       harbormaster backup <127.0.0.1:port> <new-file>
       harbormaster restore <file> <database-url>
       harbormaster set-repo-limit <127.0.0.1:port> <repo> <number|none>
       harbormaster list-repos <127.0.0.1:port>
       harbormaster new-token <machine> <new-file>";

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let words: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let words: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
    // File arguments may be any bytes the OS accepts; everything else must be UTF-8.
    let text = |at: usize| args[at].to_str().unwrap_or_else(|| exit_with_usage());
    match words[..] {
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
        ["new-token", _, _] => {
            commands::new_token(text(1), Path::new(&args[2])).unwrap_or_else(|e| fail(&*e));
        }
        [
            "backup" | "restore" | "set-repo-limit" | "list-repos" | "new-token",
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
    let said = hello::hidden(&e.to_string());
    let _ = writeln!(std::io::stderr(), "harbormaster: {said}");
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

/// `HARBORMASTER_TOKENS`, the list of the machines' tokens. Unset means that no
/// connection needs one, which only loopback permits.
fn machine_tokens() -> Result<Option<Tokens>, crewlog::Error> {
    use std::env::VarError;

    match std::env::var("HARBORMASTER_TOKENS") {
        Ok(list) => Tokens::parse(&list).map(Some),
        Err(VarError::NotPresent) => Ok(None),
        // The message of `VarError` holds the value.
        Err(VarError::NotUnicode(_)) => Err(crewlog::Error::Config(
            "bad token list: HARBORMASTER_TOKENS is not UTF-8".into(),
        )),
    }
}

/// The part of the start that can take long: a database that does not answer,
/// a lock that is held, an upgrade. It has a thread of its own, because Turso
/// opens its file with calls that block, and a stop must not wait for them.
async fn open(url: &str) -> Result<Db, crewlog::Error> {
    let url = url.to_owned();
    let runtime = tokio::runtime::Handle::current();
    let opened = tokio::task::spawn_blocking(move || {
        runtime.block_on(async {
            let db = connect(&url).await?;
            db.hold().await?;
            db.migrate().await?;
            Ok(db)
        })
    });
    opened
        .await
        .map_err(|e| crewlog::Error::Backend(e.to_string()))?
}

async fn run(url: &str, addr: &str) -> Result<(), crewlog::Error> {
    let mut stop = std::pin::pin!(stop_signal()?);
    let tokens = machine_tokens()?;
    let mut access = allowed_peers()?;
    let start = async {
        // `bind_with` refuses this too, but by then the database is made or upgraded.
        address::resolve(addr, !access.is_open(), tokens.is_some()).await?;
        open(url).await
    };
    let db = tokio::select! {
        db = start => Arc::new(db?),
        // A return would wait for the thread that opens the database.
        () = &mut stop => std::process::exit(0),
    };
    let checkpoints = Db::checkpoint_every_with(&db, checkpoint_interval(), |e| {
        let _ = writeln!(std::io::stderr(), "harbormaster: checkpoint failed: {e}");
    });
    let queue = WriterQueue::new(Arc::clone(&db));
    let writer = queue.clone();
    let tokens_state = match &tokens {
        Some(_) => "tokens are on: a connection must show one first",
        None => "tokens are off: whoever can reach the port can read and change the board",
    };
    if let Some(tokens) = tokens {
        access = access.with_tokens(tokens);
    }
    let server = Server::bind_with(addr, queue, access).await?;
    let _ = writeln!(
        std::io::stderr(),
        "harbormaster listening on {}",
        server.local_addr()
    );
    let _ = writeln!(std::io::stderr(), "harbormaster: {tokens_state}");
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
