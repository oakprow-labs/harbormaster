//! A board of which one answer is longer than the waker reads.

use std::net::SocketAddr;

use harbormaster_client::{Client, NewTask};
use harbormaster_waker::run::End;

use crate::place::{Folder, Waker, board, config, ping, shell, task, until};

/// Almost the longest line that a server takes.
const LARGE: usize = (1 << 20) - 1000;

/// So many of them are more than the 64 MiB that the waker reads.
const OVER: usize = 65;

const RUNS: &str = "echo $HARBORMASTER_WAKER_NOTE >> runs";

/// Takes the first look for the sessions and quits, so that the next waker with this state
/// looks at once and takes every ping from now on as new.
async fn first_look(server: SocketAddr, text: &str, state: &Folder) {
    let waker = Waker::start(server, config(text), state);
    until("the first look", || {
        state.read("state").contains("pc/alice")
    })
    .await;
    assert!(matches!(waker.quit().await, Ok(End::Quit)));
}

/// One waker, until it says `line`.
async fn look_until(server: SocketAddr, text: &str, state: &Folder, line: &str) -> String {
    let waker = Waker::start(server, config(text), state);
    waker.says(line).await;
    let said = waker.said();
    assert!(matches!(waker.quit().await, Ok(End::Quit)));
    said
}

async fn large_notes(client: &mut Client, task: &str, start: &str) {
    let body = format!("{start}{}", "x".repeat(LARGE));
    for number in 0..OVER {
        ping(client, &format!("large{number}"), task, &body).await;
    }
}

#[tokio::test]
async fn long_notes_on_a_task_do_not_stop_the_waking_and_its_pings_are_still_counted() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let text = shell("pc/alice", &work, RUNS) + "pings-per-task = 2\n";
    task(&mut client, "long", "nobody").await;
    task(&mut client, "other", "nobody").await;
    large_notes(&mut client, "long", "").await;
    first_look(server, &text, &state).await;

    // Pings of others count for their task, and not for another.
    ping(&mut client, "n1", "other", "@qq/x look").await;
    ping(&mut client, "n2", "long", "@qq/x look").await;
    ping(&mut client, "n3", "long", "@pc/alice look").await;
    let said = look_until(server, &text, &state, "the run is over").await;
    assert!(!said.contains("cannot read"), "{said}");
    assert_eq!(work.read("runs"), "n3\n");

    ping(&mut client, "n4", "long", "@pc/alice again").await;
    let held = r#"too many pings on task "long""#;
    let said = look_until(server, &text, &state, held).await;
    assert!(!said.contains("cannot read"), "{said}");
    assert_eq!(work.read("runs"), "n3\n");
}

#[tokio::test]
async fn pings_longer_than_one_answer_are_read_and_none_is_answered_twice() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let text = shell("pc/alice", &work, RUNS);
    task(&mut client, "long", "nobody").await;
    task(&mut client, "small", "nobody").await;
    first_look(server, &text, &state).await;
    ping(&mut client, "p0", "small", "@pc/alice first").await;
    look_until(server, &text, &state, "the run is over").await;

    // These are found by the search for pings, and ping nobody who is listed.
    large_notes(&mut client, "long", "@pc/alice2 ").await;
    ping(&mut client, "p1", "small", "@pc/alice second").await;
    look_until(server, &text, &state, "the run is over").await;
    assert_eq!(work.read("runs"), "p0\np1\n");

    task(&mut client, "mine", "pc/alice").await;
    look_until(server, &text, &state, "the run is over").await;
    assert_eq!(work.read("runs"), "p0\np1\n\n");
}

#[tokio::test]
async fn long_pings_that_are_there_at_the_first_look_start_nobody_and_a_new_one_does() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let text = shell("pc/alice", &work, RUNS);
    task(&mut client, "long", "nobody").await;
    task(&mut client, "small", "nobody").await;
    large_notes(&mut client, "long", "@pc/alice ").await;
    first_look(server, &text, &state).await;
    assert_eq!(work.read("runs"), "");

    ping(&mut client, "p1", "small", "@pc/alice look").await;
    look_until(server, &text, &state, "the run is over").await;
    assert_eq!(work.read("runs"), "p1\n");
}

#[tokio::test]
async fn long_pings_of_others_on_a_task_hold_only_the_pings_there() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let text = shell("pc/alice", &work, RUNS);
    task(&mut client, "long", "nobody").await;
    large_notes(&mut client, "long", "@zz/x ").await;
    first_look(server, &text, &state).await;

    ping(&mut client, "n1", "long", "@pc/alice look").await;
    task(&mut client, "mine", "pc/alice").await;
    let said = look_until(server, &text, &state, "the run is over").await;
    assert!(said.contains(r#"too many pings on task "long""#), "{said}");
    assert!(!said.contains("cannot read"), "{said}");
    assert_eq!(work.read("runs"), "\n");
}

#[tokio::test]
async fn tasks_that_are_longer_than_one_answer_are_named_and_a_cancel_helps() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let title = "x".repeat(LARGE);
    for number in 0..OVER {
        let id = format!("t{number}");
        let mut new = NewTask::new(&id, &title, "person");
        new.assignee = Some("pc/bob".into());
        client.create_task(&new).await.unwrap();
        let claim = client.claim_task_leased(&id, "pc/bob", 0, 900).await;
        assert!(claim.unwrap());
    }
    let waker = Waker::start(server, config(&shell("pc/alice", &work, RUNS)), &state);

    waker.says("the claimed tasks: the reply is over").await;
    for number in 0..OVER {
        let id = format!("t{number}");
        assert!(client.release_task(&id, "pc/bob", 1).await.unwrap());
    }
    waker
        .says("the open tasks: the reply is over the limit of 67108864 bytes; cancel")
        .await;

    assert!(client.cancel_task("t0", 2).await.unwrap());
    assert!(client.cancel_task("t1", 2).await.unwrap());
    task(&mut client, "mine", "pc/alice").await;
    waker.says("the run is over").await;
    assert!(matches!(waker.quit().await, Ok(End::Quit)));
}
