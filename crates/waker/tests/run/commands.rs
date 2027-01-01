//! What a person does with the waker, through the program itself.

use std::fs;
use std::process::Command;

use harbormaster_client::Client;
use harbormaster_waker::rules::SWITCH_TASK;
use serde_json::json;

use crate::place::{
    Folder, LEAVES_A_STUBBORN_ONE, LOCK_PAUSE, LOCK_TRIES, Waker, board, config, is_running,
    server, state_file, task, until,
};
use crate::restart::{
    Program, Scene, WAITS, dies_before_the_start, leaves_a_run_without_a_group,
    leaves_its_number_to_another_program,
};
use crate::scripted;

/// Runs one command to its end: whether it went well, and all that it said.
async fn command(args: &[&str]) -> (bool, String) {
    let mut tries = 0;
    loop {
        let (well, said) = command_once(args).await;
        // A lock that this process has let go of, as in `LOCK_TRIES`. `stop` is not tried
        // again, as `stop --now` has to wait for the lock by itself.
        if well || args[0] == "stop" || !said.contains(IN_USE) || tries == LOCK_TRIES {
            return (well, said);
        }
        tries += 1;
        tokio::time::sleep(LOCK_PAUSE).await;
    }
}

const IN_USE: &str = "another waker uses this state file";

async fn command_once(args: &[&str]) -> (bool, String) {
    let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
    let run = move || {
        let program = env!("CARGO_BIN_EXE_harbormaster-waker");
        Command::new(program).args(args).output().unwrap()
    };
    let output = tokio::task::spawn_blocking(run).await.unwrap();
    let said = [output.stdout, output.stderr].concat();
    (output.status.success(), String::from_utf8(said).unwrap())
}

pub async fn well(args: &[&str]) -> String {
    let (well, said) = command(args).await;
    assert!(well, "{args:?}: {said}");
    said
}

pub async fn refused(args: &[&str]) -> String {
    let (well, said) = command(args).await;
    assert!(!well, "{args:?}: {said}");
    said
}

async fn switch(client: &mut Client) -> Option<String> {
    let task = client.get_task(SWITCH_TASK).await.unwrap();
    task.map(|task| task.state)
}

impl Scene {
    fn addr(&self) -> String {
        self.server.to_string()
    }

    fn folder(&self) -> &str {
        self.state.0.to_str().unwrap()
    }

    /// The path of a config with the text of this scene.
    fn config(&self) -> String {
        self.state.write("config", &self.text);
        format!("{}/config", self.folder())
    }

    async fn status(&self) -> String {
        well(&["status", &self.addr(), &self.config(), self.folder()]).await
    }

    async fn ended(&self, program: &mut Program) {
        until("the end of the waker", || {
            let status = program.0.try_wait().unwrap();
            status.is_some_and(|status| {
                assert!(status.success(), "{status}: {}", self.state.read("said"));
                true
            })
        })
        .await;
    }
}

#[tokio::test]
async fn the_switch_is_made_turned_off_and_turned_on_again() {
    let addr = server().await;
    let mut client = Client::connect(addr).await.unwrap();
    let addr = &addr.to_string();

    // To make it would turn it on for a moment.
    let said = well(&["stop", addr]).await;
    assert!(said.contains("already off"), "{said}");
    assert_eq!(switch(&mut client).await, None);

    well(&["switch-on", addr]).await;
    assert_eq!(switch(&mut client).await.as_deref(), Some("open"));
    let said = well(&["switch-on", addr]).await;
    assert!(said.contains("already on"), "{said}");

    // Nobody takes it by mistake, whatever name of a session they have.
    for name in ["pc/alice", "nobody", "nobody/x", "harbormaster-waker/x"] {
        let claim = client.claim_task_leased(SWITCH_TASK, name, 0, 60).await;
        assert!(claim.is_err(), "{name}: {claim:?}");
    }

    well(&["stop", addr]).await;
    assert_eq!(switch(&mut client).await.as_deref(), Some("cancelled"));
    well(&["stop", addr]).await;
    well(&["switch-on", addr]).await;
    assert_eq!(switch(&mut client).await.as_deref(), Some("open"));
}

#[tokio::test]
async fn a_switch_that_somebody_took_is_reported() {
    let addr = server().await;
    let mut client = Client::connect(addr).await.unwrap();
    task(&mut client, SWITCH_TASK, "pc").await;
    let claim = client.claim_task_leased(SWITCH_TASK, "pc/alice", 0, 600);
    assert!(claim.await.unwrap());
    let addr = &addr.to_string();
    // It is off, but would be on again once the claim is given back.
    for command in ["stop", "switch-on"] {
        let said = refused(&[command, addr]).await;
        assert!(said.contains("pc/alice"), "{said}");
    }
    assert!(
        client
            .finish_task(SWITCH_TASK, "pc/alice", 1, "done")
            .await
            .unwrap()
    );
    well(&["stop", addr]).await;
    let said = refused(&["switch-on", addr]).await;
    assert!(said.contains("done"), "{said}");
}

/// Somebody changes the task between the question and the answer.
#[tokio::test]
async fn a_stop_tries_again_if_the_switch_changed_meanwhile() {
    let (addr, counts) = scripted::server(|op, number| match (op, number) {
        ("cancel_task", 1) => json!({"cancelled": false}),
        ("cancel_task", _) => json!({"cancelled": true}),
        _ => scripted::switch("open"),
    })
    .await;
    well(&["stop", &addr.to_string()]).await;
    assert_eq!(scripted::count(&counts, "cancel_task"), 2);
}

#[tokio::test]
async fn a_stop_that_does_not_reach_the_board_fails() {
    let said = refused(&["stop", "127.0.0.1:9"]).await;
    assert!(said.contains("may still be on"), "{said}");
}

/// An agent can open the switch again, but not start this waker.
#[tokio::test]
async fn only_a_start_by_a_person_undoes_a_stop() {
    let mut scene = Scene::with("echo run >> runs").await;
    let addr = &scene.addr();
    well(&["stop", addr]).await;
    let mut program = Program::start(scene.server, &scene.text, &scene.state);
    scene.ended(&mut program).await;

    let folder = scene.folder().to_owned();
    let start = ["start", addr, &folder];
    let said = refused(&start).await;
    assert!(said.contains("switch-on"), "{said}");
    assert!(scene.client.reopen_task(SWITCH_TASK, 1).await.unwrap());
    let mut program = Program::start(scene.server, &scene.text, &scene.state);
    scene.ended(&mut program).await;
    assert_eq!(scene.work.lines("runs"), 0);
    let status = scene.status().await;
    assert!(status.contains("the switch on the board: on"), "{status}");
    assert!(status.contains("until a person starts it here"), "{status}");

    well(&start).await;
    let _program = Program::start(scene.server, &scene.text, &scene.state);
    scene.runs(1).await;
    // Here the lock is really held, so there is nothing to try again for.
    let (well, said) = command_once(&start).await;
    assert!(!well && said.contains("another waker uses"), "{said}");
}

#[tokio::test]
async fn stop_now_ends_the_waker_and_all_that_its_runs_started() {
    let mut scene = Scene::with(&format!("{LEAVES_A_STUBBORN_ONE}; {WAITS}")).await;
    let mut program = Program::start(scene.server, &scene.text, &scene.state);
    scene.runs(1).await;
    let pid = program.0.id();
    let status = scene.status().await;
    assert!(status.contains(&format!("process {pid}")), "{status}");
    assert!(
        status.contains("pc/alice: runs, as process group"),
        "{status}"
    );
    let used = "pc/alice: 1 of 6 runs in the last hour, 0 of 2 for pings about no task";
    assert!(status.contains(used), "{status}");

    well(&["stop", "--now", &scene.addr(), scene.folder()]).await;
    scene.ended(&mut program).await;
    for name in ["pid", "inner"] {
        let file = scene.work.0.join(name);
        until(name, || !is_running(&file)).await;
    }
    assert_eq!(
        switch(&mut scene.client).await.as_deref(),
        Some("cancelled")
    );
    let status = scene.status().await;
    assert!(status.contains("no waker runs"), "{status}");
    assert!(!status.contains("pc/alice: runs"), "{status}");
    assert!(status.contains("until a person starts it here"), "{status}");
}

/// The waker was killed and the board is gone. The agent is ended all the same, and the
/// answer says that other machines may go on.
#[tokio::test]
async fn stop_now_needs_no_waker_and_no_board() {
    let scene = Scene::with(&format!("{LEAVES_A_STUBBORN_ONE}; {WAITS}")).await;
    scene.outlives_its_waker().await;
    let said = refused(&["stop", "--now", "127.0.0.1:9", scene.folder()]).await;
    assert!(said.contains("may still be on"), "{said}");
    for name in ["pid", "inner"] {
        let file = scene.work.0.join(name);
        until(name, || !is_running(&file)).await;
    }
    let file = state_file(&scene.state).await;
    assert!(file.load().unwrap().stopped());
}

/// A run may take long to end, and `stop --now` may be interrupted before it has.
#[tokio::test]
async fn stop_now_writes_the_stop_before_it_ends_a_run() {
    // Asked to end, the agent keeps a copy of the state as it is then, and goes on.
    let folder = Folder::new();
    let state = folder.0.join("state");
    // Its waker is gone, so what the shell says would end it.
    let keeps = format!(
        "exec > /dev/null 2>&1; trap 'cp {} seen' TERM",
        state.display()
    );
    let mut scene = Scene::with(&format!("{keeps}; {WAITS}")).await;
    scene.state = folder;
    scene.outlives_its_waker().await;
    refused(&["stop", "--now", "127.0.0.1:9", scene.folder()]).await;
    let seen = scene.work.read("seen");
    assert!(seen.contains("\"stopped\":true"), "{seen:?}");
    let pid = scene.work.0.join("pid");
    until("the end of the agent", || !is_running(&pid)).await;
}

#[tokio::test]
async fn a_run_that_stop_now_ended_is_no_failure() {
    let scene = Scene::new().await;
    scene.outlives_its_waker().await;
    // Without a board the switch stays on, so that the session can be started again.
    refused(&["stop", "--now", "127.0.0.1:9", scene.folder()]).await;
    well(&["start", &scene.addr(), scene.folder()]).await;
    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    scene.runs(2).await;
    let said = waker.said();
    assert!(!said.contains("failed"), "{said}");
    waker.quit().await.unwrap();
    let status = scene.status().await;
    let used = "pc/alice: 2 of 6 runs in the last hour, 0 of 2 for pings about no task, 0 of 5 \
                failures";
    assert!(status.contains(used), "{status}");
}

#[tokio::test]
async fn a_run_that_an_ending_waker_cut_off_is_no_failure() {
    let scene = Scene::new().await;
    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    scene.runs(1).await;
    waker.says("pc/alice: started").await;
    waker.quit().await.unwrap();
    let status = scene.status().await;
    let used = "pc/alice: 1 of 6 runs in the last hour, 0 of 2 for pings about no task, 0 of 5 \
                failures";
    assert!(status.contains(used), "{status}");
    assert!(!status.contains("pc/alice: runs"), "{status}");
}

/// The limit is reached only by the starts that the look itself would make.
#[tokio::test]
async fn a_dry_run_and_a_status_say_that_the_limit_for_all_holds_somebody() {
    let mut scene = Scene::new().await;
    scene.text = format!("runs-per-hour = 1\n{}", scene.text);
    task(&mut scene.client, "t2", "pc/marker").await;
    let (addr, config, folder) = (scene.addr(), scene.config(), scene.folder());
    let said = well(&["run", "--dry-run", &addr, &config, folder]).await;
    assert_eq!(said.matches("would be started for").count(), 1, "{said}");
    let held = "all sessions together had their runs for this hour";
    assert!(said.contains(held), "{said}");
    let status = scene.status().await;
    assert!(status.contains(held), "{status}");
}

/// Nothing shows that such a program is there, so the answer must not say that all is over.
#[tokio::test]
async fn stop_now_does_not_claim_more_than_the_process_groups() {
    // With `set -m` each program in the background gets a group of its own.
    let leaves = "bash -c 'set -m; (while [ -e $PWD ]; do sleep 1; done) < /dev/null & \
                  echo $! > outside'";
    let scene = Scene::with(&format!("{leaves}; {WAITS}")).await;
    let mut program = Program::start(scene.server, &scene.text, &scene.state);
    scene.runs(1).await;
    let said = well(&["stop", "--now", &scene.addr(), scene.folder()]).await;
    scene.ended(&mut program).await;
    assert!(!is_running(&scene.work.0.join("pid")));
    assert!(is_running(&scene.work.0.join("outside")));
    assert!(
        said.contains("a program that left its group is not seen"),
        "{said}"
    );
    assert!(!said.contains("nothing"), "{said}");
}

/// A service manager may start another waker as soon as the first one has ended.
#[tokio::test]
async fn stop_now_asks_each_waker_that_takes_the_folder() {
    let (scene, folder) = (Scene::with("echo run >> runs").await, Folder::new());
    let file = state_file(&folder).await;
    let path = folder.0.to_str().unwrap();
    let args = ["stop", "--now", "127.0.0.1:9", path];
    let both = async {
        for _ in 0..2 {
            // Each has its own state; only its id is where the command looks.
            let state = Folder::new();
            let mut program = Program::start(scene.server, &scene.text, &state);
            until("the waker", || state.read("said").contains("started")).await;
            folder.write("state.lock", &format!("{}\n", program.0.id()));
            scene.ended(&mut program).await;
        }
        drop(file);
    };
    let (said, ()) = tokio::join!(refused(&args), both);
    assert_eq!(said.matches("was asked to end").count(), 2, "{said}");
}

#[tokio::test]
async fn stop_now_leaves_another_program_alone_and_says_so() {
    let mut scene = Scene::new().await;
    let mut other = leaves_its_number_to_another_program(&mut scene).await;
    let said = refused(&["stop", "--now", &scene.addr(), scene.folder()]).await;
    let cause = format!("process group {} may be", other.id());
    assert!(said.contains(&cause), "{said}");
    assert!(said.contains("not every run here is surely over"), "{said}");
    assert_eq!(other.try_wait().unwrap(), None);
    drop(other.stdin.take());
    assert!(other.wait().unwrap().success());
}

/// A run that was over before `stop --now` is noted as over, not left marked as running.
#[tokio::test]
async fn stop_now_notes_a_run_that_is_already_over_as_over() {
    let mut scene = Scene::new().await;
    dies_before_the_start(&mut scene).await;
    well(&["stop", "--now", &scene.addr(), scene.folder()]).await;
    let status = scene.status().await;
    assert!(!status.contains("a run was about to begin"), "{status}");
}

/// Something has the input of the run, so a second agent could be started beside it.
#[tokio::test]
async fn a_run_without_a_known_group_is_neither_forgotten_nor_taken_as_over() {
    let mut scene = Scene::new().await;
    let held = leaves_a_run_without_a_group(&mut scene).await;
    let forget = ["forget-run", scene.folder(), "pc/alice"];
    let said = refused(&forget).await;
    assert!(said.contains("ended by hand"), "{said}");
    let said = refused(&["stop", "--now", &scene.addr(), scene.folder()]).await;
    assert!(said.contains("pc/alice: its run has to be ended"), "{said}");
    assert!(said.contains("not every run here is surely over"), "{said}");
    // Unlocking also frees the copies that a program being started has of the lock.
    held.unlock().unwrap();
    drop(held);
    well(&forget).await;
}

/// The time of a healthy run does not fit either once somebody has set the clock.
#[tokio::test]
async fn a_status_beside_a_waker_does_not_tell_a_person_to_forget_a_run() {
    let mut scene = Scene::new().await;
    let mut other = leaves_its_number_to_another_program(&mut scene).await;
    let start = || Program::start(scene.server, &scene.text, &scene.state);
    let mut program = start();
    until("the waker", || {
        let ended = program.0.try_wait().unwrap();
        let said = scene.state.read("said");
        if let Some(status) = ended {
            // It found a lock that this process has let go of, as in `LOCK_TRIES`.
            assert!(said.trim_end().ends_with(IN_USE), "{status}: {said}");
            program = start();
        }
        said.contains("may be a run")
    })
    .await;
    let status = scene.status().await;
    let cause = format!("process group {} is in use", other.id());
    assert!(status.contains(&cause), "{status}");
    assert!(!status.contains("forget-run"), "{status}");
    assert!(status.contains("the log of the waker"), "{status}");
    drop(other.stdin.take());
    assert!(other.wait().unwrap().success());
}

/// A mistyped folder must not look like a success, and nothing is made there.
#[tokio::test]
async fn a_folder_without_a_waker_is_refused() {
    let (addr, mut client) = board().await;
    let (addr, folder) = (&addr.to_string(), Folder::new());
    let path = folder.0.to_str().unwrap();
    for args in [
        &["stop", "--now", addr, path][..],
        &["start", addr, path],
        &["reset", path, "pc/alice"],
        &["forget-run", path, "pc/alice"],
    ] {
        let said = refused(args).await;
        assert!(said.contains("no waker has run"), "{said}");
    }
    assert!(folder.names("").is_empty());
    // The other machines are to stop in any case.
    assert_eq!(switch(&mut client).await.as_deref(), Some("cancelled"));
}

#[tokio::test]
async fn a_group_of_another_program_is_shown_and_a_person_can_let_go_of_it() {
    let mut scene = Scene::with("echo run >> runs").await;
    let mut other = leaves_its_number_to_another_program(&mut scene).await;
    let status = scene.status().await;
    let cause = format!("process group {} is in use", other.id());
    assert!(status.contains(&cause), "{status}");
    assert!(status.contains("forget-run"), "{status}");

    well(&["forget-run", scene.folder(), "pc/alice"]).await;
    let said = refused(&["forget-run", scene.folder(), "pc/alice"]).await;
    assert!(said.contains("no run"), "{said}");
    task(&mut scene.client, "t3", "pc/alice").await;
    let _program = Program::start(scene.server, &scene.text, &scene.state);
    scene.runs(1).await;
    assert_eq!(other.try_wait().unwrap(), None);
    drop(other.stdin.take());
    assert!(other.wait().unwrap().success());
}

#[tokio::test]
async fn a_run_that_goes_on_cannot_be_forgotten() {
    let scene = Scene::new().await;
    scene.outlives_its_waker().await;
    let said = refused(&["forget-run", scene.folder(), "pc/alice"]).await;
    assert!(said.contains("stop --now"), "{said}");
    let status = scene.status().await;
    assert!(
        status.contains("pc/alice: runs, as process group"),
        "{status}"
    );
    scene.work.write("go", "");
}

#[tokio::test]
async fn a_session_that_failed_too_often_starts_again_after_a_reset() {
    let mut scene = Scene::with("echo run >> runs; exit 3").await;
    scene.text = scene.text.replacen("dir = ", "failures = 1\ndir = ", 1);
    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    waker.says("failed too often").await;
    waker.quit().await.unwrap();
    let status = scene.status().await;
    assert!(status.contains("1 of 1 failures"), "{status}");
    assert!(status.contains("pc/alice: failed too often"), "{status}");

    let said = refused(&["reset", scene.folder(), "pc/bob"]).await;
    assert!(said.contains("\"pc/bob\""), "{said}");
    well(&["reset", scene.folder(), "pc/alice"]).await;
    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    scene.runs(2).await;
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn a_dry_run_says_who_would_be_started_and_changes_nothing() {
    let mut scene = Scene::new().await;
    task(&mut scene.client, "t\u{202e}2", "pc/marker").await;
    let (addr, config, folder) = (scene.addr(), scene.config(), scene.folder());
    let dry_run = ["run", "--dry-run", &addr, &config, folder];
    let said = well(&dry_run).await;
    assert!(
        said.contains("pc/alice: would be started for task \"t1\""),
        "{said}"
    );
    assert!(
        said.contains("pc/marker: would be started for task"),
        "{said}"
    );
    assert!(!said.contains('\u{202e}'), "{said:?}");
    assert_eq!(scene.state.names(""), ["config"]);
    assert!(scene.work.names("").is_empty());

    well(&["stop", &addr]).await;
    let said = well(&dry_run).await;
    assert!(!said.contains("started for"), "{said}");
    assert!(said.contains("stopped by the switch"), "{said}");
}

#[tokio::test]
async fn a_status_needs_no_board_and_shows_a_damaged_state() {
    let scene = Scene::new().await;
    let config = scene.config();
    let status = ["status", "127.0.0.1:9", &config, scene.folder()];
    let said = refused(&status).await;
    assert!(
        said.contains("the switch on the board: not known"),
        "{said}"
    );
    assert!(said.contains("0 of 20 runs"), "{said}");
    fs::write(scene.state.0.join("state"), "nonsense").unwrap();
    let said = refused(&status).await;
    assert!(said.contains("the state file is damaged"), "{said}");
}
