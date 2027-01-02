//! Starting one agent and ending it.

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use harbormaster_waker::run::{End, RunError};

use crate::place::{
    Folder, LEAVES_A_STUBBORN_ONE, Waker, board, config, is_running, ping, shell, task, until,
};

#[tokio::test]
async fn an_agent_gets_the_ids_in_its_environment_and_nothing_else_from_the_board() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let odd = "$(touch bad);\"'\u{202e} t";
    let script = "env | grep ^HARBORMASTER_WAKER | sort > env; cat > in; echo $# > args; \
                  echo out; echo err >&2; touch done";
    let waker = Waker::start(server, config(&shell("pc/alice", &work, script)), &state);
    task(&mut client, odd, "pc/alice").await;
    waker.says("the run is over").await;
    let env = work.read("env");
    assert_eq!(env.lines().count(), 4, "{env}");
    for line in [
        "HARBORMASTER_WAKER_SESSION=pc/alice\n",
        &format!("HARBORMASTER_WAKER_TASK={odd}\n"),
        "HARBORMASTER_WAKER_TASKS=1\n",
        "HARBORMASTER_WAKER_PINGS=0\n",
    ] {
        assert!(env.contains(line), "{env}");
    }
    assert!(client.cancel_task(odd, 0).await.unwrap());

    task(&mut client, "about", "somebody").await;
    let body = "@pc/alice \u{202e}\u{1b}[2J$(touch bad)\n; touch bad";
    ping(&mut client, "n1", "about", body).await;
    waker.says_times("the run is over", 2).await;
    let env = work.read("env");
    for line in [
        "HARBORMASTER_WAKER_NOTE=n1\n",
        "HARBORMASTER_WAKER_NOTE_TASK=about\n",
        "HARBORMASTER_WAKER_PINGS=1\n",
        "HARBORMASTER_WAKER_TASKS=0\n",
    ] {
        assert!(env.contains(line), "{env}");
    }
    assert!(!env.contains("HARBORMASTER_WAKER_TASK="), "{env}");

    assert_eq!(
        (work.read("in"), work.read("args")),
        (String::new(), "0\n".into())
    );
    assert!(work.names("bad").is_empty());
    let said = waker.said();
    assert!(!said.contains(['\u{202e}', '\u{1b}']), "{said:?}");
    assert!(!said.contains("2J"), "{said:?}");
    let logs = state.names("output-");
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert_eq!(state.read(&logs[0]), "out\nerr\n");
    assert!(matches!(waker.quit().await, Ok(End::Quit)));
}

#[tokio::test]
async fn the_output_that_is_kept_has_a_limit_and_a_file_in_the_folder() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let script = "echo first; head -c 3000000 /dev/zero; touch done";
    // Names that would leave the folder as a path, or that would share a file.
    let text = [r"pc/..", r"pc/a\b", "pc/a_b", "pc/A_b"]
        // One run for each, so that no second one writes to its file during the checks.
        .map(|name| shell(name, &work, script) + "starts-per-task = 1\n")
        .concat();
    let waker = Waker::start(server, config(&text), &state);
    for (id, name) in [
        ("t1", "pc/.."),
        ("t2", r"pc/a\b"),
        ("t3", "pc/a_b"),
        ("t4", "pc/A_b"),
    ] {
        task(&mut client, id, name).await;
    }
    waker.says_times("the run is over", 4).await;
    assert!(work.0.join("done").exists());
    let logs = state.names("output-");
    assert_eq!(logs.len(), 4, "{logs:?}");
    for log in &logs {
        let file = state.0.join(log);
        let meta = std::fs::metadata(&file).unwrap();
        assert!(
            (1 << 20..(1 << 20) + 100).contains(&meta.len()),
            "{}",
            meta.len()
        );
        assert_eq!(meta.permissions().mode() & 0o077, 0);
        assert!(state.0.join(log).starts_with(&state.0));
        let text = std::fs::read(&file).unwrap();
        assert!(text.starts_with(b"first\n") && text.ends_with(b"left out]\n"));
    }
    waker.quit().await.unwrap();
}

/// The rest is read too: an agent whose output has no reader is ended by its next line.
#[tokio::test]
async fn an_agent_with_more_output_than_is_kept_can_go_on() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let script = "exec head -c 3000000 /dev/zero";
    let waker = Waker::start(server, config(&shell("pc/alice", &work, script)), &state);
    task(&mut client, "t1", "pc/alice").await;
    waker.says("pc/alice: the run").await;
    let said = waker.said();
    assert!(said.contains("the run is over"), "{said}");
    waker.quit().await.unwrap();
}

/// The agent and what it started ignore the request to end.
#[tokio::test]
async fn a_run_past_its_time_ends_with_everything_it_started() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let forever = "trap '' TERM; while [ -e $PWD ]; do sleep 1; done";
    let script = format!("({forever}) & echo $! > inner; echo $$ > outer; {forever}");
    let mut config = config(&shell("pc/alice", &work, &script));
    config.sessions[0].limits.run_time = Duration::from_secs(3);
    let waker = Waker::start(server, config, &state);
    task(&mut client, "t1", "pc/alice").await;
    waker.says("the run failed: it took too long").await;
    for name in ["outer", "inner"] {
        let file = work.0.join(name);
        until(name, || !is_running(&file)).await;
    }
    // The next run waits, as after any failure.
    waker.says("waits after a run that failed").await;
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn what_an_agent_leaves_behind_ends_with_its_run() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let script = "(while [ -e $PWD ]; do sleep 1; done) & echo $! > inner";
    let waker = Waker::start(server, config(&shell("pc/alice", &work, script)), &state);
    task(&mut client, "t1", "pc/alice").await;
    waker.says("the run is over").await;
    let inner = work.0.join("inner");
    until("the end of the inner process", || !is_running(&inner)).await;
    waker.quit().await.unwrap();
}

/// If the waker dies, the next one has to know of every agent that ever began.
#[tokio::test]
async fn an_agent_begins_only_when_its_group_is_on_disk() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let script = format!("cp {}/state seen; echo $$ > pid", state.0.display());
    let waker = Waker::start(server, config(&shell("pc/alice", &work, &script)), &state);
    task(&mut client, "t1", "pc/alice").await;
    waker.says("pc/alice: the run is over").await;
    let group = format!("\"group\":{}", work.read("pid").trim());
    let seen = work.read("seen");
    assert!(seen.contains(&group), "{group} is not in {seen}");
    waker.quit().await.unwrap();
}

/// The shell that waits for the group on disk says why it could not start the program.
#[tokio::test]
async fn a_program_that_the_system_cannot_start_counts_as_a_failed_run() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    work.write("agent", "#!/nowhere/shell\n");
    let agent = work.0.join("agent");
    let text = format!("[pc/alice]\nprogram = {}\n", agent.display());
    // First it may not be started at all.
    let waker = Waker::start(server, config(&text), &state);
    task(&mut client, "t1", "pc/alice").await;
    waker.says("the run failed: could not start: ").await;
    waker.quit().await.unwrap();

    std::fs::set_permissions(&agent, PermissionsExt::from_mode(0o700)).unwrap();
    let state = Folder::new();
    let waker = Waker::start(server, config(&text), &state);
    waker
        .says("could not start, or ended as if: exit status: 12")
        .await;
    let logs = state.names("output-");
    assert!(state.read(&logs[0]).contains("agent"), "{logs:?}");
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn a_cause_that_went_away_is_said_again_when_it_is_back() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let script = "while [ -e $PWD ] && [ ! -e go ]; do sleep 0.1; done; rm go";
    let waker = Waker::start(server, config(&shell("pc/alice", &work, script)), &state);
    task(&mut client, "t1", "pc/alice").await;
    waker.says("pc/alice: a run is not over").await;
    work.write("go", "");
    waker.says_times("pc/alice: a run is not over", 2).await;
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn a_program_that_is_not_there_counts_as_a_failed_run() {
    let (server, mut client) = board().await;
    let state = Folder::new();
    let config = config("[pc/alice]\nprogram = /nowhere/agent\n");
    let waker = Waker::start(server, config, &state);
    task(&mut client, "t1", "pc/alice").await;
    waker
        .says("pc/alice: the run failed: could not start")
        .await;
    waker.says("waits after a run that failed").await;
    assert_eq!(waker.said().matches("could not start").count(), 1);
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn a_state_that_cannot_be_written_starts_nobody() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    task(&mut client, "t1", "pc/alice").await;
    // A folder in the way of the new file.
    std::fs::create_dir(state.0.join("state.new")).unwrap();
    let config = config(&shell("pc/alice", &work, "touch started"));
    let ended = Waker::start(server, config, &state).end().await;
    assert!(matches!(ended, Err(RunError::State(_))), "{ended:?}");
    assert!(state.names("output-").is_empty() && work.names("").is_empty());
}

/// Without a state nobody can be started, and then nobody would watch what is running.
#[tokio::test]
async fn a_write_that_fails_later_ends_the_runs_too() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let script = "echo $$ > pid; while [ -e $PWD ]; do sleep 1; done";
    let text = shell("pc/alice", &work, script) + &shell("pc/bob", &work, "touch bob");
    let waker = Waker::start(server, config(&text), &state);
    task(&mut client, "t1", "pc/alice").await;
    let pid = work.0.join("pid");
    until("the group on disk", || {
        state.read("state").contains("group") && work.lines("pid") == 1
    })
    .await;
    std::fs::create_dir(state.0.join("state.new")).unwrap();
    task(&mut client, "t2", "pc/bob").await;
    let ended = waker.end().await;
    assert!(matches!(ended, Err(RunError::State(_))), "{ended:?}");
    until("the end of the agent", || !is_running(&pid)).await;
    assert!(work.names("bob").is_empty());
}

/// The runs end at different times, and no end can be written.
#[tokio::test]
async fn a_failed_write_ends_every_run_whole_and_not_only_the_first() {
    let (server, mut client) = board().await;
    let state = Folder::new();
    let (first, early, late) = (Folder::new(), Folder::new(), Folder::new());
    let waits = "while [ -e $PWD ] && [ ! -e go ]; do sleep 0.1; done";
    let stays = format!("{LEAVES_A_STUBBORN_ONE}; {waits}");
    let text = shell("pc/first", &first, waits)
        + &shell("pc/early", &early, &stays)
        + &shell("pc/late", &late, &stays);
    let waker = Waker::start(server, config(&text), &state);
    for name in ["first", "early", "late"] {
        task(&mut client, name, &format!("pc/{name}")).await;
    }
    until("three groups on disk", || {
        state.read("state").matches("group").count() == 3
    })
    .await;
    for folder in [&early, &late] {
        until("the inner process", || folder.lines("inner") == 1).await;
    }
    std::fs::create_dir(state.0.join("state.new")).unwrap();
    // What this one leaves is ended by force some seconds from now, and what the late one
    // has started some seconds after the first one has ended.
    early.write("go", "");
    tokio::time::sleep(Duration::from_secs(2)).await;
    first.write("go", "");
    let ended = waker.end().await;
    assert!(matches!(ended, Err(RunError::State(_))), "{ended:?}");
    for folder in [&early, &late] {
        let inner = folder.0.join("inner");
        until("the end of the inner process", || !is_running(&inner)).await;
    }
}

/// The next look is far away, so the end of the run is all that happens.
#[tokio::test]
async fn an_end_that_cannot_be_written_ends_the_waker() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let script = "while [ -e $PWD ] && [ ! -e go ]; do sleep 0.1; done";
    let mut config = config(&shell("pc/alice", &work, script));
    config.poll = Duration::from_secs(600);
    task(&mut client, "t1", "pc/alice").await;
    let waker = Waker::start(server, config, &state);
    until("the group on disk", || {
        state.read("state").contains("group")
    })
    .await;
    std::fs::create_dir(state.0.join("state.new")).unwrap();
    work.write("go", "");
    let ended = waker.end().await;
    assert!(matches!(ended, Err(RunError::State(_))), "{ended:?}");
}

#[tokio::test]
async fn a_waker_that_is_asked_to_end_says_if_it_cannot_write_that() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    let script = "while [ -e $PWD ]; do sleep 0.1; done";
    let waker = Waker::start(server, config(&shell("pc/alice", &work, script)), &state);
    task(&mut client, "t1", "pc/alice").await;
    until("the group on disk", || {
        state.read("state").contains("group")
    })
    .await;
    std::fs::create_dir(state.0.join("state.new")).unwrap();
    let ended = waker.quit().await;
    assert!(matches!(ended, Err(RunError::State(_))), "{ended:?}");
}

#[tokio::test]
async fn a_damaged_state_starts_nobody() {
    let (server, mut client) = board().await;
    let (state, work) = (Folder::new(), Folder::new());
    task(&mut client, "t1", "pc/alice").await;
    state.write("state", "harbormaster-waker state 1\nhalf");
    let config = config(&shell("pc/alice", &work, "touch started"));
    let ended = Waker::start(server, config, &state).end().await;
    assert!(matches!(ended, Err(RunError::State(_))), "{ended:?}");
    assert!(work.names("").is_empty());
}

/// An id with a line break is not given to a program. At most 20 of these are named at once.
#[tokio::test]
async fn what_is_held_back_and_not_named_is_counted() {
    for (held, rest) in [(20, None), (21, Some(1)), (25, Some(5))] {
        let (server, mut client) = board().await;
        for i in 0..held {
            task(&mut client, &format!("t\n{i}"), "pc/alice").await;
        }
        let (state, work) = (Folder::new(), Folder::new());
        let waker = Waker::start(server, config(&shell("pc/alice", &work, "true")), &state);
        let named = "pc/alice: the id ";
        waker.says_times(named, 20).await;
        task(&mut client, "late\n", "pc/alice").await;
        waker.says("late").await;
        let said = waker.said();
        assert!(matches!(waker.quit().await, Ok(End::Quit)));

        assert_eq!(said.matches(named).count(), 21, "{held}: {said}");
        let counts: Vec<&str> = said
            .lines()
            .filter(|line| line.ends_with(" more are held back"))
            .collect();
        let expected: Vec<String> = rest
            .iter()
            .map(|rest| format!("{rest} more are held back"))
            .collect();
        assert_eq!(counts, expected, "{held}: {said}");
    }
}
