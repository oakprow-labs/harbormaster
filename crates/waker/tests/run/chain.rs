//! Agents that wake each other, and the switch.

use harbormaster_client::{Client, Note, Task};
use harbormaster_waker::rules::SWITCH_TASK;
use harbormaster_waker::run::End;

use crate::place::{Folder, Waker, board, config, ping, shell, task, until};

/// Not a test of its own: this is the agent of the tests below. It answers the ping that
/// woke it with a ping for the session that the file `talk` names.
#[tokio::test]
async fn answers() {
    let Ok(me) = std::env::var("HARBORMASTER_WAKER_SESSION") else {
        return;
    };
    let note = std::env::var("HARBORMASTER_WAKER_NOTE").unwrap();
    let about = std::env::var("HARBORMASTER_WAKER_NOTE_TASK").unwrap();
    let talk = std::fs::read_to_string("talk").unwrap();
    let (server, other) = talk.split_once(' ').unwrap();
    let mut client = Client::connect(server.parse().unwrap()).await.unwrap();
    // The text differs each time, so only the count of the pings can end this.
    let body = format!("@{other}: I read {note}, your turn");
    let answer = Note::new(format!("{note}+"), 1, me, "handoff", body);
    client.insert_note_on_task(&answer, &about).await.unwrap();
}

/// Waits until the waker has looked once: pings that are there by then start nobody.
async fn first_look(state: &Folder) {
    until("the first look", || state.0.join("state").exists()).await;
}

/// A session that answers `other` for ever, with no hourly limit in its way.
fn talker(name: &str, folder: &Folder, server: std::net::SocketAddr, other: &str) -> String {
    folder.write("talk", &format!("{server} {other}"));
    let program = std::env::current_exe().unwrap();
    format!(
        "[{name}]\nprogram = {}\narg = chain::answers\narg = --exact\ndir = {}\nruns-per-hour = 100\n",
        program.display(),
        folder.0.display()
    )
}

#[tokio::test]
async fn two_agents_that_ping_each_other_for_ever_stop_at_the_limit() {
    let (server, mut client) = board().await;
    let (state, a, b) = (Folder::new(), Folder::new(), Folder::new());
    let text = talker("pc/alice", &a, server, "pc/bob") + &talker("pc/bob", &b, server, "pc/alice");
    let waker = Waker::start(server, config(&text), &state);
    first_look(&state).await;
    task(&mut client, "t1", "person").await;
    ping(&mut client, "n", "t1", "@pc/alice go").await;
    waker.says("pc/alice: too many pings on task \"t1\"").await;
    task(&mut client, "t2", "pc/alice").await;
    // A further run, for the task, shows that the board was looked at again. It fails, as
    // there is no ping to answer.
    waker.says("pc/alice: the run failed").await;
    let said = waker.said();
    assert_eq!(said.matches("the run is over").count(), 10, "{said}");
    assert_eq!(said.matches("too many pings").count(), 1, "{said}");
    assert_eq!(client.list_notes("t1").await.unwrap().len(), 11);
    waker.quit().await.unwrap();
}

/// Each machine has a waker and a state of its own, so only the board can count for both.
#[tokio::test]
async fn two_agents_on_two_machines_stop_at_the_same_limit() {
    let (server, mut client) = board().await;
    let (state_a, state_b) = (Folder::new(), Folder::new());
    let (a, b) = (Folder::new(), Folder::new());
    let alice = config(&talker("pc/alice", &a, server, "mac/bob"));
    let bob = config(&talker("mac/bob", &b, server, "pc/alice"));
    let on_pc = Waker::start(server, alice, &state_a);
    let on_mac = Waker::start(server, bob, &state_b);
    first_look(&state_a).await;
    first_look(&state_b).await;
    task(&mut client, "t1", "person").await;
    ping(&mut client, "n", "t1", "@pc/alice go").await;
    on_pc.says("pc/alice: too many pings on task \"t1\"").await;
    for waker in [&on_pc, &on_mac] {
        waker.says_times("the run is over", 5).await;
        assert_eq!(waker.said().matches("started").count(), 5);
    }
    assert_eq!(client.list_notes("t1").await.unwrap().len(), 11);
    on_pc.quit().await.unwrap();
    on_mac.quit().await.unwrap();
}

/// Says how it was woken, then waits until `go` has as many lines as there were runs.
const WAITS: &str = "echo $HARBORMASTER_WAKER_PINGS >> runs; \
    while [ -e $PWD ] && [ $(cat go | wc -l) -lt $(cat runs | wc -l) ]; do sleep 0.1; done";

#[tokio::test]
async fn five_pings_during_a_run_give_one_more_run() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    work.write("go", "");
    let text = shell("pc/alice", &work, WAITS);
    let waker = Waker::start(server, config(&text), &state);
    task(&mut client, "t1", "person").await;
    first_look(&state).await;
    ping(&mut client, "n0", "t1", "@pc/alice go").await;
    waker.says("started").await;
    for n in 1..=5 {
        let body = format!("@pc/alice more: {n}");
        ping(&mut client, &format!("n{n}"), "t1", &body).await;
    }
    ping(&mut client, "copy", "t1", "@pc/alice more: 3").await;
    waker.says("a run is not over").await;
    work.write("go", "1\n");
    waker.says_times("started", 2).await;
    work.write("go", "1\n2\n");
    waker.says_times("the run is over", 2).await;
    work.write("go", "1\n2\n3\n");
    task(&mut client, "t2", "pc/alice").await;
    waker.says_times("the run is over", 3).await;
    assert_eq!(work.read("runs"), "1\n5\n0\n");
    waker.quit().await.unwrap();
}

async fn switch(client: &mut Client) -> Task {
    client.get_task(SWITCH_TASK).await.unwrap().unwrap()
}

#[tokio::test]
async fn a_switch_that_was_off_is_not_turned_on_again_from_the_board() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    work.write("go", "");
    let text = shell("pc/alice", &work, WAITS);
    let waker = Waker::start(server, config(&text), &state);
    task(&mut client, "t1", "pc/alice").await;
    waker.says("started").await;

    assert!(client.cancel_task(SWITCH_TASK, 0).await.unwrap());
    waker.says("stopped by the switch").await;
    let version = switch(&mut client).await.version;
    assert!(client.reopen_task(SWITCH_TASK, version).await.unwrap());
    assert_eq!(switch(&mut client).await.state, "open");
    ping(&mut client, "n1", "t1", "@pc/alice go on").await;
    // The agent that was running may finish.
    assert!(!waker.said().contains("the run is over"));
    work.write("go", "1\n2\n3\n");
    assert!(matches!(waker.end().await, Ok(End::Switch)));

    let again = Waker::start(server, config(&text), &state);
    assert!(matches!(again.end().await, Ok(End::Switch)));
    assert_eq!(work.lines("runs"), 1);
}

/// No run ends later that would write the state as well.
#[tokio::test]
async fn a_switch_seen_off_while_nobody_runs_is_remembered_too() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let text = shell("pc/alice", &work, "touch started");
    let waker = Waker::start(server, config(&text), &state);
    first_look(&state).await;
    assert!(client.cancel_task(SWITCH_TASK, 0).await.unwrap());
    assert!(matches!(waker.end().await, Ok(End::Switch)));

    let version = switch(&mut client).await.version;
    assert!(client.reopen_task(SWITCH_TASK, version).await.unwrap());
    task(&mut client, "t1", "pc/alice").await;
    let again = Waker::start(server, config(&text), &state);
    assert!(matches!(again.end().await, Ok(End::Switch)));
    assert!(work.names("").is_empty());
}

#[tokio::test]
async fn a_board_without_the_switch_starts_nobody() {
    let server = crate::place::server().await;
    let mut client = Client::connect(server).await.unwrap();
    task(&mut client, "t1", "pc/alice").await;
    let (state, work) = (Folder::new(), Folder::new());
    let config = config(&shell("pc/alice", &work, "touch started"));
    let ended = Waker::start(server, config, &state).end().await;
    assert!(matches!(ended, Ok(End::Switch)), "{ended:?}");
    assert!(work.names("").is_empty());
}
