//! The whole program at work: a server, and agents that are really started.

#[cfg(unix)]
mod agents;
#[cfg(unix)]
mod chain;
#[cfg(unix)]
mod claims;
#[cfg(unix)]
mod commands;
#[cfg(unix)]
mod large;
#[cfg(unix)]
mod place;
#[cfg(unix)]
mod restart;
#[cfg(unix)]
mod scripted;
#[cfg(unix)]
mod status;
#[cfg(unix)]
mod streams;

/// Without process groups a run could not be ended whole.
#[cfg(not(unix))]
#[tokio::test]
async fn nothing_runs_where_there_are_no_process_groups() {
    use harbormaster_waker::config::Config;
    use harbormaster_waker::run::{RunError, run};

    let config = Config::parse("[pc/alice]\nprogram = C:\\bin\\agent.exe\n").unwrap();
    let server = "127.0.0.1:9".parse().unwrap();
    let never = std::future::pending();
    let folder = std::env::temp_dir();
    let ended = run(server, &config, &folder, |_| {}, never).await;
    assert!(matches!(ended, Err(RunError::NoGroups)), "{ended:?}");
}
