//! A board of which one answer is longer than the waker reads.

use harbormaster_client::{Client, NewTask};
use harbormaster_waker::run::End;

use crate::place::{Folder, Waker, board, config, ping, shell, task, until};

/// Almost the longest line that a server takes.
const LARGE: usize = (1 << 20) - 1000;

/// So many of them are more than the 64 MiB that the waker reads.
const OVER: usize = 65;

const RUNS: &str = "echo run >> runs";

/// A waker that has had its first look, so that every ping from now on is a new one.
async fn waker(server: std::net::SocketAddr, text: &str, state: &Folder) -> Waker {
    let waker = Waker::start(server, config(text), state);
    until("the first look", || {
        state.read("state").contains("pc/alice")
    })
    .await;
    waker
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
    let waker = waker(server, &text, &state).await;

    // Pings of others count for their task, and not for another.
    ping(&mut client, "n1", "other", "@qq/x look").await;
    ping(&mut client, "n2", "long", "@qq/x look").await;
    ping(&mut client, "n3", "long", "@pc/alice look").await;
    waker.says("the run is over").await;
    assert_eq!(work.lines("runs"), 1);

    ping(&mut client, "n4", "long", "@pc/alice again").await;
    waker.says(r#"too many pings on task "long""#).await;
    assert_eq!(work.lines("runs"), 1);
    assert!(!waker.said().contains("cannot read"), "{}", waker.said());
    assert!(matches!(waker.quit().await, Ok(End::Quit)));
}

#[tokio::test]
async fn pings_that_are_longer_than_one_answer_start_nobody_and_the_log_says_why() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let text = shell("pc/alice", &work, RUNS);
    task(&mut client, "long", "nobody").await;
    large_notes(&mut client, "long", "@pc/alice ").await;
    task(&mut client, "mine", "pc/alice").await;
    let waker = Waker::start(server, config(&text), &state);
    waker
        .says(
            "cannot read the board: the pings on the board: the reply is over the limit of \
             67108864 bytes; no note is ever removed, see Known limits in docs/WAKER.md",
        )
        .await;
    assert!(matches!(waker.quit().await, Ok(End::Quit)));
    assert_eq!(work.lines("runs"), 0);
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
