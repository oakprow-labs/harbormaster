//! What a status and a dry run say, from a folder in which no agent is started.

use std::fs;
use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use harbormaster_waker::rules::SWITCH_TASK;
use harbormaster_waker::state::State;
use harbormaster_waker::state_file::StateFile;
use serde_json::{Value, json};

use crate::commands::{refused, well};
use crate::place::{Folder, board};
use crate::restart::{Program, Scene};

const ALICE: &str = "[pc/alice]\nprogram = /bin/true\n";

/// The status of the waker with this folder and a config with this text.
async fn status(addr: SocketAddr, folder: &Folder, text: &str) -> String {
    folder.write("config", text);
    let config = format!("{}/config", folder.0.display());
    let folder = folder.0.to_str().unwrap();
    well(&["status", &addr.to_string(), &config, folder]).await
}

/// A session with these starts and nothing else.
fn session(starts: &[i64], running: bool) -> Value {
    let starts = starts
        .iter()
        .map(|at| json!({"at": at, "taskless_ping": false}));
    json!({
        "starts": Vec::from_iter(starts), "running": running, "failures": 0, "failed_at": 0,
        "pings": {}, "forgotten_until": 0,
    })
}

/// A folder that a waker left with this state. The state is written elsewhere, as a program
/// that another test is starting can hold the lock that this takes for a moment longer.
fn left_with(stopped: bool, sessions: Value) -> Folder {
    let state = json!({"stopped": stopped, "tasks": {}, "sessions": sessions});
    let state: State = serde_json::from_value(state).unwrap();
    let (elsewhere, folder) = (Folder::new(), Folder::new());
    let path = elsewhere.0.join("state");
    StateFile::open(&path).unwrap().save(&state).unwrap();
    fs::copy(path, folder.0.join("state")).unwrap();
    folder.write("state.lock", "");
    folder
}

#[tokio::test]
async fn a_dry_run_with_nothing_to_do_says_so() {
    let (addr, _) = board().await;
    let folder = Folder::new();
    folder.write("config", ALICE);
    let config = format!("{}/config", folder.0.display());
    let folder = folder.0.to_str().unwrap();
    let said = well(&["run", "--dry-run", &addr.to_string(), &config, folder]).await;
    assert!(said.contains("nobody would be started"), "{said}");
}

#[tokio::test]
async fn a_dry_run_does_not_hold_back_the_run_it_would_start() {
    let scene = Scene::new().await;
    scene.state.write("config", &scene.text);
    let config = format!("{}/config", scene.state.0.display());
    let (addr, folder) = (scene.server.to_string(), scene.state.0.to_str().unwrap());
    let said = well(&["run", "--dry-run", &addr, &config, folder]).await;
    assert!(
        said.contains("pc/alice: would be started for task \"t1\""),
        "{said}"
    );
    assert!(!said.contains("a run is not over"), "{said}");
}

#[tokio::test]
async fn a_status_says_why_the_switch_is_off() {
    let (addr, mut client) = board().await;
    assert!(client.cancel_task(SWITCH_TASK, 0).await.unwrap());
    let said = status(addr, &Folder::new(), ALICE).await;
    let why = "the switch on the board: off, its task is \"cancelled\"";
    assert!(said.contains(why), "{said}");
}

/// The state and the look at the board both know of the stop.
#[tokio::test]
async fn a_status_says_a_stop_at_the_switch_once() {
    let (addr, _) = board().await;
    let said = status(addr, &left_with(true, json!({})), ALICE).await;
    let line = "stopped by the switch, until a person starts it here";
    assert_eq!(said.matches(line).count(), 1, "{said}");
}

#[tokio::test]
async fn a_status_says_whether_a_waker_ever_ran_there() {
    let (addr, _) = board().await;
    let said = status(addr, &Folder::new(), ALICE).await;
    assert!(
        said.contains("no waker has run with this folder yet"),
        "{said}"
    );
    let said = status(addr, &left_with(false, json!({})), ALICE).await;
    assert!(said.contains("no waker runs with this folder"), "{said}");
}

/// The id of a waker that died may be that of any program by now, here of this test.
#[tokio::test]
async fn a_status_does_not_take_another_program_for_a_waker() {
    let (addr, _) = board().await;
    let folder = Folder::new();
    folder.write("state.lock", &format!("{}\n", std::process::id()));
    let said = status(addr, &folder, ALICE).await;
    assert!(said.contains("no waker runs with this folder"), "{said}");
}

/// Without the end of its line an id may be cut short, and so be that of another waker.
#[tokio::test]
async fn an_id_that_is_not_written_whole_names_no_waker() {
    let (addr, _) = board().await;
    let (waker, folder) = (Folder::new(), Folder::new());
    let program = Program::start(addr, ALICE, &waker);
    let id = program.0.id();
    folder.write("state.lock", &id.to_string());
    let said = status(addr, &folder, ALICE).await;
    assert!(said.contains("no waker runs with this folder"), "{said}");
    folder.write("state.lock", &format!("{id}\n"));
    let said = status(addr, &folder, ALICE).await;
    let runs = format!("a waker runs with this folder: process {id}");
    assert!(said.contains(&runs), "{said}");
}

#[tokio::test]
async fn a_status_says_that_a_run_was_about_to_begin() {
    let (addr, _) = board().await;
    let sessions = json!({"pc/alice": session(&[1], true), "pc/bob": session(&[1], false)});
    let said = status(addr, &left_with(false, sessions), ALICE).await;
    assert!(
        said.contains("pc/alice: a run was about to begin"),
        "{said}"
    );
    assert!(!said.contains("pc/bob"), "{said}");
}

#[tokio::test]
async fn a_status_counts_all_starts_together() {
    let (addr, _) = board().await;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = now.as_secs() as i64;
    let sessions = json!({
        "pc/alice": session(&[now, now], false),
        "pc/bob": session(&[now - 3700, now], false),
    });
    let text = format!("{ALICE}[pc/bob]\nprogram = /bin/true\n");
    let said = status(addr, &left_with(false, sessions), &text).await;
    let all = "all sessions: 3 of 20 runs in the last hour";
    assert!(said.contains(all), "{said}");
}

#[tokio::test]
async fn a_run_of_another_session_is_not_forgotten_by_mistake() {
    let folder = left_with(false, json!({"pc/alice": session(&[1], true)}));
    let before = folder.read("state");
    let said = refused(&["forget-run", folder.0.to_str().unwrap(), "pc/bob"]).await;
    assert!(said.contains("no run of \"pc/bob\""), "{said}");
    assert_eq!(folder.read("state"), before);
}
