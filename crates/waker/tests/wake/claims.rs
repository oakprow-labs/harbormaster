//! A task whose claim has ended is work again, by the server's clock.

use crate::board::{Waker, alice, config, task};
use harbormaster_client::Task;
use harbormaster_waker::config::Config;
use harbormaster_waker::rules::{Board, Cause, Start, decide};
use harbormaster_waker::state::State;
use serde_json::json;

/// The server's time on the boards here.
const SERVER: i64 = 1_000_000;

/// `t1`, claimed by `owner` until `ends`.
fn claimed(assignee: Option<&str>, owner: &str, ends: Option<i64>, version: i64) -> Task {
    let mut task = task("t1", assignee, version);
    task.state = "claimed".into();
    task.owner = Some(owner.into());
    task.lease_until = ends;
    task
}

/// A claim of `pc/alice` on her own task that ended `ago` seconds before [`SERVER`].
fn ended(ago: i64, version: i64) -> Task {
    claimed(Some("pc/alice"), "pc/alice", Some(SERVER - ago), version)
}

fn board(open: Vec<Task>, claimed: Vec<Task>, server_time: Option<i64>) -> Board {
    Board {
        switch_on: true,
        open_tasks: open,
        notes: Vec::new(),
        pings_on_task: [].into(),
        claimed_tasks: claimed,
        server_time,
    }
}

/// Decides, keeps the state and ends the run, if there is one, with success.
fn run(waker: &mut Waker, board: &Board, now: i64) -> Option<Start> {
    let decision = decide(&waker.config, &waker.state, board, now);
    waker.state = decision.state;
    if let Some(start) = &decision.start {
        waker.state.run_ended(&start.session, true, now);
    }
    decision.start
}

fn starts(config: Config, task: Task, server_time: Option<i64>, now: i64) -> bool {
    let board = board(Vec::new(), vec![task], server_time);
    run(&mut Waker::new(config), &board, now).is_some()
}

#[test]
fn an_ended_claim_counts_from_a_minute_after_its_end() {
    for (ago, counts) in [
        (-1, false),
        (0, false),
        (59, false),
        (60, true),
        (61, true),
        (86_400, true),
    ] {
        let found = starts(alice(), ended(ago, 1), Some(SERVER), 5000);
        assert_eq!(found, counts, "ended {ago} s ago");
    }
    let start = run(
        &mut Waker::new(alice()),
        &board(Vec::new(), vec![ended(60, 1)], Some(SERVER)),
        5000,
    );
    let expected = Start {
        session: "pc/alice".into(),
        task: Some("t1".into()),
        tasks: 1,
        note: None,
        note_task: None,
        pings: 0,
    };
    assert_eq!(start, Some(expected));
}

/// The clock of this machine says nothing about a claim.
#[test]
fn a_live_claim_starts_nobody_whatever_the_clock_here_says() {
    for now in [0, SERVER - 3600, SERVER, SERVER + 3600, i64::MAX] {
        assert!(
            !starts(alice(), ended(-1, 1), Some(SERVER), now),
            "clock at {now}"
        );
        assert!(
            starts(alice(), ended(3600, 1), Some(SERVER), now),
            "clock at {now}"
        );
    }
}

#[test]
fn without_the_servers_time_or_an_end_no_claim_has_ended() {
    assert!(!starts(alice(), ended(3600, 1), None, i64::MAX));
    let endless = claimed(Some("pc/alice"), "pc/alice", None, 1);
    assert!(!starts(alice(), endless, Some(SERVER), i64::MAX));
    let far = claimed(Some("pc/alice"), "pc/alice", Some(i64::MAX), 1);
    assert!(!starts(alice(), far, Some(i64::MAX), i64::MAX));
}

#[test]
fn only_the_claim_of_the_session_on_a_task_for_it_counts() {
    let machine = || config("", &[("pc/alice", "machine-tasks = yes")]);
    for (config, assignee, owner, counts) in [
        (alice(), Some("pc/alice"), "pc/alice", true),
        (alice(), Some("pc/alice"), "pc/bob", false),
        (alice(), Some("pc/alice"), "pc/alice-2", false),
        (alice(), Some("pc/bob"), "pc/alice", false),
        (alice(), None, "pc/alice", false),
        (alice(), Some("pc"), "pc/alice", false),
        (machine(), Some("pc"), "pc/alice", true),
        (machine(), Some("pc"), "pc/bob", false),
        (machine(), None, "pc/alice", false),
    ] {
        let task = claimed(assignee, owner, Some(SERVER - 3600), 1);
        let found = starts(config, task, Some(SERVER), 5000);
        assert_eq!(found, counts, "for {assignee:?}, held by {owner}");
    }
}

#[test]
fn a_task_in_another_state_with_an_old_end_starts_nobody() {
    for state in ["done", "failed", "cancelled", "waiting", "new"] {
        let mut task = ended(3600, 1);
        task.state = state.into();
        assert!(!starts(alice(), task, Some(SERVER), 5000), "{state}");
    }
}

/// An agent that claims and dies every time: each takeover raises the version.
#[test]
fn a_claim_does_not_start_the_count_of_a_task_again() {
    let mut waker = Waker::new(alice());
    let open = board(vec![task("t1", Some("pc/alice"), 0)], Vec::new(), None);
    assert!(run(&mut waker, &open, 1000).is_some());
    for version in [1, 2] {
        let live = board(Vec::new(), vec![ended(-600, version)], Some(SERVER));
        assert_eq!(run(&mut waker, &live, 2000), None, "{version}");
        let dead = board(Vec::new(), vec![ended(600, version)], Some(SERVER));
        assert!(run(&mut waker, &dead, 2000).is_some(), "{version}");
    }
    let dead = board(Vec::new(), vec![ended(600, 3)], Some(SERVER));
    let held = waker.decide_board(&dead, 2000);
    let task = "t1".to_owned();
    assert_eq!(held, [Cause::TaskStarts { task, version: 3 }]);
    assert_eq!(run(&mut waker, &dead, 1_000_000), None);

    // A person gives the task out again, which is a change.
    let again = board(vec![task_for_alice(4)], Vec::new(), None);
    assert!(run(&mut waker, &again, 1_000_000).is_some());
}

/// The claim had ended when the claimed tasks were read, and the task was given out again
/// before the open ones were. Each look sees both.
#[test]
fn a_claim_older_than_the_open_task_does_not_take_its_count_back() {
    let mut waker = Waker::new(alice());
    let both = board(vec![task_for_alice(2)], vec![ended(600, 1)], Some(SERVER));
    for now in [1000, 2000, 3000] {
        assert!(run(&mut waker, &both, now).is_some(), "{now}");
    }
    assert_eq!(run(&mut waker, &both, 4000), None);
}

/// The claim was made and ended between two looks.
#[test]
fn an_ended_claim_that_was_never_seen_live_keeps_the_count_too() {
    let mut waker = Waker::new(alice());
    for now in [1000, 2000, 3000] {
        let open = board(vec![task_for_alice(0)], Vec::new(), None);
        assert!(run(&mut waker, &open, now).is_some(), "{now}");
    }
    let dead = board(Vec::new(), vec![ended(600, 1)], Some(SERVER));
    assert_eq!(run(&mut waker, &dead, 4000), None);
}

/// The two lists of a board are read one after the other, so a task can be in both.
#[test]
fn an_open_task_that_is_also_claimed_starts_nobody() {
    for (owner, claim) in [("pc/alice", 1), ("pc/alice", 0), ("pc/bob", 1)] {
        let live = claimed(Some("pc/alice"), owner, Some(SERVER + 600), claim);
        let both = board(vec![task_for_alice(0)], vec![live], Some(SERVER));
        let start = run(&mut Waker::new(alice()), &both, 5000);
        assert_eq!(start, None, "claimed by {owner} at version {claim}");
    }
}

#[test]
fn a_task_that_is_open_at_a_higher_version_than_its_ended_claim_counts_once() {
    let both = board(vec![task_for_alice(2)], vec![ended(600, 1)], Some(SERVER));
    let start = run(&mut Waker::new(alice()), &both, 5000).unwrap();
    assert_eq!((start.task.as_deref(), start.tasks), (Some("t1"), 1));
}

#[test]
fn an_old_open_copy_of_a_claimed_task_gives_no_further_start() {
    let mut waker = Waker::new(alice());
    let open = board(vec![task_for_alice(0)], Vec::new(), None);
    for now in [1000, 2000, 3000] {
        assert!(run(&mut waker, &open, now).is_some(), "{now}");
    }
    let both = board(vec![task_for_alice(0)], vec![ended(600, 1)], Some(SERVER));
    assert_eq!(run(&mut waker, &both, 4000), None);
}

/// Past 5000 remembered tasks, the ones that are gone are forgotten at a start.
#[test]
fn the_count_of_a_claimed_task_is_not_forgotten() {
    let mut tasks: serde_json::Map<String, serde_json::Value> = (0..5000)
        .map(|n| (format!("gone-{n}"), json!({"version": 0, "starts": 1})))
        .collect();
    tasks.insert("t1".into(), json!({"version": 0, "starts": 3}));
    let state = json!({"stopped": false, "tasks": tasks, "sessions": {}});
    let mut waker = Waker::new(alice());
    waker.state = serde_json::from_value::<State>(state).unwrap();

    let other = task("t2", Some("pc/alice"), 0);
    let live = board(vec![other], vec![ended(-600, 1)], Some(SERVER));
    assert!(run(&mut waker, &live, 5000).is_some());
    let dead = board(Vec::new(), vec![ended(600, 1)], Some(SERVER));
    assert_eq!(run(&mut waker, &dead, 5000), None);
}

fn task_for_alice(version: i64) -> Task {
    task("t1", Some("pc/alice"), version)
}

impl Waker {
    fn decide_board(&self, board: &Board, now: i64) -> Vec<Cause> {
        let held = decide(&self.config, &self.state, board, now).held;
        held.into_iter().map(|held| held.cause).collect()
    }
}
