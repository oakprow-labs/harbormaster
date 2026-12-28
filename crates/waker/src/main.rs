use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;

use harbormaster_waker::config::Config;
use harbormaster_waker::run::{End, run};

const USAGE: &str = "usage: harbormaster-waker check <config file>
       harbormaster-waker run <server ip:port> <config file> <folder for its state>";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let command = args.first().and_then(|command| command.to_str());
    match (command, args.get(1..).unwrap_or_default()) {
        (Some("check"), [file]) => check(Path::new(file)),
        (Some("run"), [server, file, folder]) => {
            let server = server.to_string_lossy();
            // An address, not a name: DNS must not decide who can start agents here.
            let Ok(server) = server.parse() else {
                say(&format!(
                    "{server:?} is not an address with a port\n{USAGE}"
                ));
                return ExitCode::from(2);
            };
            match wake(server, Path::new(file), Path::new(folder)).await {
                Ok(End::Switch | End::Quit) => ExitCode::SUCCESS,
                Err(e) => {
                    say(&format!("nobody is started: {e}"));
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn check(file: &Path) -> ExitCode {
    match read(file) {
        Ok(config) => {
            println!(
                "the config is right; at most {} runs an hour for all of:",
                config.runs_per_hour
            );
            for session in &config.sessions {
                println!(
                    "{}: {:?}, at most {} runs an hour",
                    session.name, session.program, session.limits.runs_per_hour
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("harbormaster-waker: {file:?}: {e}");
            ExitCode::FAILURE
        }
    }
}

fn read(file: &Path) -> Result<Config, Box<dyn std::error::Error>> {
    Ok(Config::parse(&std::fs::read_to_string(file)?)?)
}

async fn wake(
    server: SocketAddr,
    file: &Path,
    folder: &Path,
) -> Result<End, Box<dyn std::error::Error>> {
    let config = read(file).map_err(|e| format!("{file:?}: {e}"))?;
    let quit = asked_to_end()?;
    Ok(run(server, &config, folder, say, quit).await?)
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
