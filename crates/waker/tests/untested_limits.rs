//! Limits of the waker that no older test reaches: the count in the line about sessions
//! that are held back, and the size limit of a state file.

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(unix)]
use std::time::Duration;

use harbormaster_waker::state_file::{self, StateError};

/// A folder that is removed also when a test fails.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("harbormaster-waker-{name}-{}-{next}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        Self(folder)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A state file of exactly 64 MiB is decoded; one byte more is refused before it is
/// decoded. The format line names format 2, so a file that is decoded gives `OtherFormat`,
/// while one that is too large gives `Damaged`. Both files are sparse.
#[test]
fn a_state_file_at_the_size_limit_is_read_and_a_larger_one_is_refused() {
    const MAX_BYTES: u64 = 64 * 1024 * 1024;
    let folder = Folder::new("state-size");
    let path = folder.0.join("state");
    let header = b"harbormaster-waker state 2\n";

    let sparse = |len: u64| {
        let mut file = File::create(&path).unwrap();
        file.write_all(header).unwrap();
        file.set_len(len).unwrap();
    };

    sparse(MAX_BYTES);
    assert_eq!(fs::metadata(&path).unwrap().len(), MAX_BYTES);
    assert!(matches!(
        state_file::read(&path),
        Err(StateError::OtherFormat)
    ));

    sparse(MAX_BYTES + 1);
    assert_eq!(fs::metadata(&path).unwrap().len(), MAX_BYTES + 1);
    assert!(matches!(state_file::read(&path), Err(StateError::Damaged)));
}

/// Only a failure reaches this limit; the test waits for lines that the waker says.
#[cfg(unix)]
const LIMIT: Duration = Duration::from_secs(120);

#[cfg(unix)]
async fn board_with_odd_tasks(count: usize) -> std::net::SocketAddr {
    use std::sync::Arc;

    use crewlog::{Store, connect};
    use harbormaster::{Server, WriterQueue};
    use harbormaster_client::{Client, NewTask};
    use harbormaster_waker::rules::SWITCH_TASK;

    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    let server = Server::bind("127.0.0.1:0", WriterQueue::new(Arc::new(db)))
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());

    let mut client = Client::connect(addr).await.unwrap();
    client
        .create_task(&NewTask::new(SWITCH_TASK, "T", "person"))
        .await
        .unwrap();
    for i in 0..count {
        let mut task = NewTask::new(format!("t\n{i}"), "T", "person");
        task.assignee = Some("pc/alice".into());
        client.create_task(&task).await.unwrap();
    }
    addr
}

/// Twenty held sessions are all said; more add one line with how many were not said.
#[cfg(unix)]
#[tokio::test]
async fn the_number_of_held_back_sessions_is_said_when_some_are_not_listed() {
    use harbormaster_waker::config::Config;
    use harbormaster_waker::run::{End, RunError, run};

    for (held, more) in [(20, None), (21, Some(1)), (25, Some(5))] {
        let addr = board_with_odd_tasks(held).await;
        let folder = Folder::new("held-back");
        let config = Config::parse("[pc/alice]\nprogram = /bin/sh\n").unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let (quit, asked) = tokio::sync::oneshot::channel::<()>();
        let state_folder = folder.0.clone();
        let mut say = move |line: &str| {
            let _ = tx.send(line.to_owned());
        };
        let ended = tokio::spawn(async move {
            let asked = async {
                let _ = asked.await;
            };
            run(addr, &config, &state_folder, &mut say, asked).await
        });

        let wait = async {
            let mut lines: Vec<String> = Vec::new();
            let mut held_lines = 0;
            while held_lines < 20 && !lines.iter().any(|line| line.contains("more are held back")) {
                let Some(line) = rx.recv().await else {
                    break;
                };
                if line.starts_with("pc/alice: the id ") {
                    held_lines += 1;
                }
                lines.push(line);
            }
            lines
        };
        let mut lines = tokio::time::timeout(LIMIT, wait)
            .await
            .expect("the waker said what it held back");
        let _ = quit.send(());
        let ended = tokio::time::timeout(LIMIT, ended)
            .await
            .expect("the waker ended in time")
            .unwrap();
        if matches!(ended, Err(RunError::NoGroups)) {
            // Some sandboxes refuse process-group signals, so run() stops before it looks at
            // the board. Nothing here starts an agent, but the waker checks groups first.
            return;
        }
        while let Ok(line) = rx.try_recv() {
            lines.push(line);
        }

        assert!(matches!(ended, Ok(End::Quit)), "case {held}: {ended:?}");
        let held_lines = lines
            .iter()
            .filter(|line| line.starts_with("pc/alice: the id "))
            .count();
        let more_lines: Vec<&str> = lines
            .iter()
            .filter(|line| line.ends_with(" more are held back"))
            .map(String::as_str)
            .collect();
        assert_eq!(held_lines, 20, "case {held}: {lines:?}");
        match more {
            None => assert!(more_lines.is_empty(), "case {held}: {lines:?}"),
            Some(count) => {
                let wanted = format!("{count} more are held back");
                assert_eq!(more_lines, [wanted.as_str()], "case {held}: {lines:?}");
            }
        }
        assert_eq!(lines.len(), 20 + usize::from(more.is_some()), "case {held}");
    }
}
