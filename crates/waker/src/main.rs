use std::path::Path;
use std::process::ExitCode;

use harbormaster_waker::config::Config;

const USAGE: &str = "usage: harbormaster-waker check <config file>";

/// Checking a config is all this program does so far. It cannot start an agent.
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [command, file] = args.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if command != "check" {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    match check(Path::new(file)) {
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

fn check(file: &Path) -> Result<Config, Box<dyn std::error::Error>> {
    Ok(Config::parse(&std::fs::read_to_string(file)?)?)
}
