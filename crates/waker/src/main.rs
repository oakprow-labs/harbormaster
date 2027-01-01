use std::ffi::OsString;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;

#[cfg(unix)]
use harbormaster_waker::commands;
use harbormaster_waker::config::Config;
use harbormaster_waker::run::{End, problem, run};
use harbormaster_waker::switch::{SwitchError, turn_off, turn_on};

const USAGE: &str = "\
usage: harbormaster-waker check <config file>
       harbormaster-waker run [--dry-run] <server ip:port> <config file> <folder for its state>
       harbormaster-waker status <server ip:port> <config file> <folder>
for all machines:
       harbormaster-waker stop <server ip:port>
       harbormaster-waker switch-on <server ip:port>
for this machine:
       harbormaster-waker stop --now <server ip:port> <folder>
       harbormaster-waker start <server ip:port> <folder>
       harbormaster-waker reset <folder> <session>
       harbormaster-waker forget-run <folder> <session>";

type Answer = Result<(), Box<dyn std::error::Error>>;

/// Set for every agent that a waker starts, and for all that the agent starts.
const AGENT: &str = "HARBORMASTER_WAKER_SESSION";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match command(&args).await {
        Some(Ok(())) => ExitCode::SUCCESS,
        Some(Err(e)) => {
            // An error can name any argument that is a file or a folder.
            let secret = args.iter().any(|a| may_hold_password(&a.to_string_lossy()));
            say(&match secret {
                true => "an argument looks like a database URL, which no command here takes; \
                         the reason is not shown"
                    .into(),
                false => e.to_string(),
            });
            ExitCode::FAILURE
        }
        None => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// Does what the arguments say. `None` if they are no command.
async fn command(args: &[OsString]) -> Option<Answer> {
    let words: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    let words: Vec<_> = words.iter().map(AsRef::as_ref).collect();
    let path = |at: usize| args.get(at).map(Path::new).unwrap_or(Path::new(""));
    let is_for_a_person = matches!(
        words[..],
        ["run", _, _, _]
            | ["switch-on", _]
            | ["start", _, _]
            | ["reset", _, _]
            | ["forget-run", _, _]
    );
    // It stops no agent that means it, only one that errs.
    if is_for_a_person && std::env::var_os(AGENT).is_some() {
        let refusal = "a waker started the caller of this command, and only a person may use it";
        return Some(Err(refusal.into()));
    }
    Some(match words[..] {
        ["check", _] => check(path(1)),
        ["run", server, _, _] => wake(address(server)?, path(2), path(3)).await,
        ["stop", server] => stop(address(server)?).await,
        ["switch-on", server] => switch_on(address(server)?).await,
        #[cfg(unix)]
        ["run", "--dry-run", server, _, _] => {
            let server = address(server)?;
            match read(path(3)) {
                Ok(config) => commands::dry_run(server, &config, path(4), print).await,
                Err(e) => Err(e),
            }
        }
        #[cfg(unix)]
        ["status", server, _, _] => {
            let server = address(server)?;
            match read(path(2)) {
                Ok(config) => commands::status(server, &config, path(3), print).await,
                Err(e) => Err(e),
            }
        }
        #[cfg(unix)]
        ["stop", "--now", server, _] => stop_now(address(server)?, path(3)).await,
        #[cfg(unix)]
        ["start", server, _] => {
            let started = commands::start(address(server)?, path(2)).await;
            started.map(|()| print("a waker may run here again; start it with `run`"))
        }
        #[cfg(unix)]
        ["reset", _, session] => commands::reset(path(1), session),
        #[cfg(unix)]
        ["forget-run", _, session] => commands::forget_run(path(1), session).await,
        #[cfg(not(unix))]
        ["run", "--dry-run", _, _, _]
        | ["status", _, _, _]
        | ["stop", "--now", _, _]
        | ["start", _, _]
        | ["reset", _, _]
        | ["forget-run", _, _] => Err(harbormaster_waker::run::RunError::NoGroups.into()),
        _ => return None,
    })
}

/// Whether `text` may have a password in it, so that no message may show it.
fn may_hold_password(text: &str) -> bool {
    // A drive such as `C:\` is no user name.
    let text = match text.as_bytes() {
        [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => &text[2..],
        _ => text,
    };
    let after_colon = |rest: &str| rest.contains('@') || rest.contains("%40");
    text.contains("://")
        || text.contains('?')
        || text.contains("password=")
        || text.starts_with("postgres:")
        || text.starts_with("postgresql:")
        || text
            .split_once(':')
            .is_some_and(|(_, rest)| after_colon(rest))
}

/// An address, not a name: DNS must not decide who can start agents here.
fn address(text: &str) -> Option<SocketAddr> {
    let address = text.parse().ok();
    if address.is_none() {
        let port = text.rsplit_once(':').map(|(_, port)| port.parse::<u16>());
        let url = text.contains(['@', '/', '?', '=']) || port.is_some_and(|port| port.is_err());
        let given = match url {
            true => "the server argument".into(),
            false => format!("{text:?}"),
        };
        say(&format!("{given} is not an address with a port"));
    }
    address
}

fn check(file: &Path) -> Answer {
    let config = read(file)?;
    let problems: Vec<_> = config.sessions.iter().filter_map(problem).collect();
    if !problems.is_empty() {
        return Err(problems.join("\n").into());
    }
    print(&format!(
        "the config is right; at most {} runs an hour for all of:",
        config.runs_per_hour
    ));
    for session in &config.sessions {
        print(&format!(
            "{}: {:?}, at most {} runs an hour",
            session.name, session.program, session.limits.runs_per_hour
        ));
    }
    Ok(())
}

fn read(file: &Path) -> Result<Config, Box<dyn std::error::Error>> {
    let config = std::fs::read_to_string(file).map_err(|e| format!("{file:?}: {e}"))?;
    Ok(Config::parse(&config).map_err(|e| format!("{file:?}: {e}"))?)
}

async fn stop(server: SocketAddr) -> Answer {
    match turn_off(server).await {
        Ok(true) => print("the switch is off: no machine starts anybody any more"),
        Ok(false) => print("the switch was already off"),
        Err(e @ SwitchError::Claimed(_)) => return Err(e.into()),
        Err(e) => return Err(format!("the switch may still be on: {e}").into()),
    }
    Ok(())
}

async fn switch_on(server: SocketAddr) -> Answer {
    print(match turn_on(server).await? {
        true => "the switch is on; a waker that saw it off needs `start` on its machine",
        false => "the switch was already on",
    });
    Ok(())
}

/// Neither part waits for the other, and one that fails does not keep the other from its
/// work.
#[cfg(unix)]
async fn stop_now(server: SocketAddr, folder: &Path) -> Answer {
    let (board, here) = tokio::join!(stop(server), commands::end_here(folder, print));
    if let Err(e) = &board {
        say(&e.to_string());
    }
    here?;
    print(
        "the waker here and the process groups of its runs are over; a program that left its \
         group is not seen, and may go on",
    );
    board.map_err(|_| "other machines may go on".into())
}

async fn wake(server: SocketAddr, file: &Path, folder: &Path) -> Answer {
    let nobody = |e: Box<dyn std::error::Error>| format!("nobody is started: {e}");
    let config = read(file).map_err(nobody)?;
    let quit = asked_to_end()?;
    match run(server, &config, folder, say, quit).await {
        Ok(End::Switch | End::Quit) => Ok(()),
        Err(e) => Err(nobody(e.into()).into()),
    }
}

/// One line of an answer. A reader that is gone is no reason for a panic.
fn print(line: &str) {
    let _ = writeln!(io::stdout(), "{line}");
}

/// One line of the log. A log that cannot be written is no reason to leave runs unwatched,
/// which a panic would do.
fn say(line: &str) {
    let _ = writeln!(io::stderr(), "harbormaster-waker: {line}");
}

/// Done when the system or a person at the keyboard asks this program to end.
#[cfg(unix)]
fn asked_to_end() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
            _ = hangup.recv() => {}
        }
    })
}

#[cfg(not(unix))]
fn asked_to_end() -> io::Result<impl Future<Output = ()>> {
    Ok(std::future::pending())
}
