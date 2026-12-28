//! The parts of the wake rules that depend on what a real server answers.

use std::sync::Arc;

use crate::board::{Seen, Waker, config};
use crewlog::{Store, connect};
use harbormaster::{Server, WriterQueue};
use harbormaster_client::{Client, NewTask, Note};
use harbormaster_waker::ping::{pinged, search_pattern};
use harbormaster_waker::rules::{SWITCH_TASK, is_switch_on};

async fn start() -> Client {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    let server = Server::bind("127.0.0.1:0", WriterQueue::new(Arc::new(db)))
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    Client::connect(addr).await.unwrap()
}

#[tokio::test]
async fn the_search_finds_the_pings_with_their_task_and_time() {
    let mut client = start().await;
    let task = NewTask::new("t1", "T", "person");
    client.create_task(&task).await.unwrap();
    let ping = |id: &str, body: &str| Note::new(id, 1, "pc/eve", "handoff", body);
    let on_task = ping("n1", "@pc/50%_off look");
    client.insert_note_on_task(&on_task, "t1").await.unwrap();
    for (id, body) in [
        ("n2", "@pc/50%_off\nlook"),
        ("n3", "@pc/50xx_off look"),
        ("n4", "@pc/50%xoff look"),
        ("n5", "see @pc/50%_off"),
        ("n6", "@PC/50%_OFF look"),
    ] {
        client.insert_note(&ping(id, body)).await.unwrap();
    }

    let name = "pc/50%_off";
    let found = client
        .search_notes_pattern(&search_pattern([name]))
        .await
        .unwrap();
    let ids: Vec<&str> = found.iter().map(|note| note.id.as_str()).collect();
    assert_eq!(ids, ["n1", "n2", "n6"]);
    let pings: Vec<&Note> = found
        .iter()
        .filter(|note| pinged(&note.body) == Some(name))
        .collect();
    let tasks: Vec<_> = pings.iter().map(|note| note.task.as_deref()).collect();
    assert_eq!(tasks, [Some("t1"), None]);
    assert!(pings.iter().all(|note| note.received_at > Some(0)));
}

#[tokio::test]
async fn a_task_and_a_ping_on_a_real_board_start_the_session() {
    let mut client = start().await;
    let mut waker = Waker::new(config("", &[("pc/alice", "")]));
    let mut mine = NewTask::new("t1", "T", "person");
    mine.assignee = Some("pc/alice".into());
    client.create_task(&mine).await.unwrap();
    let mut waiting = NewTask::new("t2", "T", "person");
    waiting.assignee = Some("pc/alice".into());
    waiting.blocked_by = vec!["t1".into()];
    client.create_task(&waiting).await.unwrap();
    let ping = Note::new("n1", 1, "pc/eve", "handoff", "@pc/alice look");
    client.insert_note_on_task(&ping, "t1").await.unwrap();

    let seen = Seen {
        tasks: client.list_tasks(Some("open")).await.unwrap(),
        notes: client.search_notes_pattern("@%").await.unwrap(),
    };
    let start = waker.look(&seen, 1000).unwrap();
    assert_eq!((start.task.as_deref(), start.tasks), (Some("t1"), 1));
    assert_eq!((start.note.as_deref(), start.pings), (Some("n1"), 1));
    assert_eq!(start.note_task.as_deref(), Some("t1"));
}

#[tokio::test]
async fn the_switch_goes_off_with_its_task() {
    let mut client = start().await;
    let switch = client.get_task(SWITCH_TASK).await.unwrap();
    assert!(!is_switch_on(switch.as_ref()));
    let task = NewTask::new(SWITCH_TASK, "Waking agents is allowed", "person");
    client.create_task(&task).await.unwrap();
    let switch = client.get_task(SWITCH_TASK).await.unwrap();
    assert!(is_switch_on(switch.as_ref()));
    assert!(client.cancel_task(SWITCH_TASK, 0).await.unwrap());
    let switch = client.get_task(SWITCH_TASK).await.unwrap();
    assert!(!is_switch_on(switch.as_ref()));
}
