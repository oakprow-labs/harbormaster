//! What happens to a run when its waker ends or dies.

use std::fs::{File, OpenOptions};
use std::net::SocketAddr;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use harbormaster_client::Client;
use harbormaster_waker::rules::{Board, SWITCH_TASK, decide};
use harbormaster_waker::run::End;
use harbormaster_waker::state::State;
use harbormaster_waker::state_file::StateFile;

use crate::place::{
    Folder, LEAVES_A_STUBBORN_ONE, Waker, board, config, is_running, ping, shell, task, until,
};

/// The program itself, which is ended if a test fails.
pub struct Program(pub Child);

impl Program {
    /// Starts it with this config. What it says is added to the file `said` in `folder`.
    pub fn start(server: SocketAddr, text: &str, folder: &Folder) -> Self {
        folder.write("config", &format!("poll-seconds = 2\n{text}"));
        let said = folder.0.join("said");
        let said = OpenOptions::new().create(true).append(true).open(said);
        let child = Command::new(env!("CARGO_BIN_EXE_harbormaster-waker"))
            .args(["run", &server.to_string()])
            .args([folder.0.join("config"), folder.0.clone()])
            // As if an agent had started it.
            .env("HARBORMASTER_WAKER_NOTE", "inherited")
            .stdin(Stdio::null())
            .stderr(said.unwrap())
            .spawn()
            .unwrap();
        Self(child)
    }

    pub fn kill(mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Counts itself in `runs` and waits for the file `go`.
pub const WAITS: &str =
    "echo $$ > pid; echo run >> runs; while [ -e $PWD ] && [ ! -e go ]; do sleep 0.1; done";

/// A board with a task for pc/alice, and a config with that session and pc/marker.
pub struct Scene {
    pub server: SocketAddr,
    pub client: Client,
    pub state: Folder,
    pub work: Folder,
    pub text: String,
}

impl Scene {
    pub async fn new() -> Self {
        Self::with(WAITS).await
    }

    /// With another script for pc/alice.
    pub async fn with(script: &str) -> Self {
        let (server, mut client) = board().await;
        task(&mut client, "t1", "pc/alice").await;
        let work = Folder::new();
        let marker = shell("pc/marker", &work, "echo run >> marks");
        let text = shell("pc/alice", &work, script) + &marker;
        let state = Folder::new();
        Self {
            server,
            client,
            state,
            work,
            text,
        }
    }

    pub async fn runs(&self, times: usize) {
        until("a run", || self.work.lines("runs") >= times).await;
    }

    /// Starts pc/alice with a waker that then is killed, once it has written the group.
    pub async fn outlives_its_waker(&self) {
        let program = Program::start(self.server, &self.text, &self.state);
        self.runs(1).await;
        until("the group on disk", || {
            self.state.read("state").contains("group")
        })
        .await;
        program.kill();
    }

    /// Starts pc/marker, which shows that the waker has looked at the board since.
    pub async fn mark(&mut self) {
        task(&mut self.client, "t2", "pc/marker").await;
        until("the marker", || self.work.lines("marks") >= 1).await;
    }
}

/// The agent goes on without its waker. The next waker sees that and starts no other one
/// beside it, and it knows when the agent has ended.
#[tokio::test]
async fn an_agent_that_outlives_its_waker_is_not_started_a_second_time() {
    let mut scene = Scene::new().await;
    let program = Program::start(scene.server, &scene.text, &scene.state);
    scene.runs(1).await;
    until("the group on disk", || {
        scene.state.read("state").contains("group")
    })
    .await;
    program.kill();
    assert!(is_running(&scene.work.0.join("pid")));

    let mut program = Program::start(scene.server, &scene.text, &scene.state);
    scene.mark().await;
    assert_eq!(scene.work.lines("runs"), 1);
    let said = scene.state.read("said");
    assert!(
        said.contains("pc/alice: a run from before is not over"),
        "{said}"
    );

    scene.work.write("go", "");
    until("the end of the first run", || {
        scene.state.read("said").contains("nobody saw how it ended")
    })
    .await;
    // Asked to end, the program does so without an error.
    let pid = program.0.id().to_string();
    let sent = Command::new("kill").args(["-s", "TERM", &pid]).status();
    assert!(sent.unwrap().success());
    until("the end of the program", || {
        program.0.try_wait().unwrap().is_some_and(|status| {
            assert!(status.success(), "{status}");
            true
        })
    })
    .await;
    assert_eq!(scene.work.lines("runs"), 1);
}

#[tokio::test]
async fn an_agent_that_outlives_its_waker_still_has_a_time_limit() {
    let scene = Scene::new().await;
    let program = Program::start(scene.server, &scene.text, &scene.state);
    scene.runs(1).await;
    until("the group on disk", || {
        scene.state.read("state").contains("group")
    })
    .await;
    program.kill();

    let mut config = config(&scene.text);
    config.sessions[0].limits.run_time = Duration::ZERO;
    let waker = Waker::start(scene.server, config, &scene.state);
    waker
        .says("pc/alice: the run failed: it took too long")
        .await;
    let pid = scene.work.0.join("pid");
    until("the end of the agent", || !is_running(&pid)).await;
    waker.quit().await.unwrap();
    assert_eq!(scene.work.lines("runs"), 1);
}

/// The start of a script whose agent has let go of its input, and with it of the lock, once
/// it counts itself in `runs`.
const LETS_GO: &str = "exec < /dev/null; ";

#[tokio::test]
async fn an_agent_without_its_input_is_not_started_a_second_time() {
    let mut scene = Scene::with(&format!("{LETS_GO}{WAITS}")).await;
    scene.outlives_its_waker().await;
    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    waker.says("pc/alice: a run from before is not over").await;
    scene.mark().await;
    assert!(is_running(&scene.work.0.join("pid")));
    assert!(!waker.said().contains("nobody saw"), "{}", waker.said());
    scene.work.write("go", "");
    waker.says("nobody saw how it ended").await;
    assert_eq!(scene.work.lines("runs"), 1);
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn an_agent_without_its_input_still_has_a_time_limit() {
    let script = format!("{LETS_GO}{LEAVES_A_STUBBORN_ONE}; {WAITS}");
    let scene = Scene::with(&script).await;
    scene.outlives_its_waker().await;
    let mut config = config(&scene.text);
    config.sessions[0].limits.run_time = Duration::ZERO;
    let waker = Waker::start(scene.server, config, &scene.state);
    waker
        .says("pc/alice: the run failed: it took too long")
        .await;
    for name in ["pid", "inner"] {
        let file = scene.work.0.join(name);
        until(name, || !is_running(&file)).await;
    }
    waker.quit().await.unwrap();
    assert_eq!(scene.work.lines("runs"), 1);
}

/// After a restart of the machine the number of a group can be that of any program. It is
/// not ended, though the time of the run is long over, and nobody is started beside it.
#[tokio::test]
async fn a_group_that_may_be_another_ones_is_left_alone() {
    let mut scene = Scene::new().await;
    let mut other = leaves_its_number_to_another_program(&mut scene).await;
    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    let warning = format!("process group {} may be a run from before", other.id());
    waker.says(&warning).await;
    task(&mut scene.client, "t3", "pc/alice").await;
    waker.says("pc/alice: a run is not over").await;
    scene.mark().await;
    assert_eq!(other.try_wait().unwrap(), None);
    // It ends when its input does.
    drop(other.stdin.take());
    assert!(other.wait().unwrap().success());
    waker.says("pc/alice: the run failed").await;
    waker.quit().await.unwrap();
    assert_eq!(scene.work.lines("runs"), 0);
}

/// Replaces the task by a ping, as if the waker saw that and died after it wrote that it
/// starts pc/alice, and before it did.
pub async fn dies_before_the_start(scene: &mut Scene) {
    assert!(scene.client.cancel_task("t1", 0).await.unwrap());
    task(&mut scene.client, "about", "person").await;
    ping(&mut scene.client, "n1", "about", "@pc/alice look").await;
    write_start(scene).await;
}

/// A run is noted as going on, but its group is a program that is no agent. That ends when
/// its input does.
pub async fn leaves_its_number_to_another_program(scene: &mut Scene) -> Child {
    dies_before_the_start(scene).await;
    let mut other = Command::new("cat");
    other.stdin(Stdio::piped()).process_group(0);
    let other = other.spawn().unwrap();
    let file = StateFile::open(&scene.state.0.join("state")).unwrap();
    let mut state = file.load().unwrap();
    state.run_in_group("pc/alice", other.id());
    file.save(&state).unwrap();
    other
}

/// A run is noted as going on whose group nobody knows. Its input is locked until the file
/// is dropped.
pub async fn leaves_a_run_without_a_group(scene: &mut Scene) -> File {
    dies_before_the_start(scene).await;
    // Let a waker make the file whose lock shows that a run goes on, and take that lock.
    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    waker.says("nobody saw how it ended").await;
    waker.quit().await.unwrap();
    let names = scene.state.names("run-pc_alice-");
    assert_eq!(names.len(), 1, "{names:?}");
    let held = File::open(scene.state.0.join(&names[0])).unwrap();
    held.lock().unwrap();
    write_start(scene).await;
    held
}

async fn write_start(scene: &mut Scene) {
    let config = config(&scene.text);
    let file = StateFile::open(&scene.state.0.join("state")).unwrap();
    let mut board = Board {
        switch_on: true,
        open_tasks: Vec::new(),
        notes: Vec::new(),
        pings_on_task: [("about".to_owned(), 1)].into(),
    };
    // Pings that are there at the first look start nobody.
    let first = decide(&config, &State::default(), &board, 1000);
    board.notes = scene.client.search_notes_pattern("@%").await.unwrap();
    let decision = decide(&config, &first.state, &board, 1000);
    assert!(decision.start.is_some());
    file.save(&decision.state).unwrap();
}

#[tokio::test]
async fn a_start_that_a_crash_prevented_is_lost_and_not_made_up_for() {
    let mut scene = Scene::new().await;
    dies_before_the_start(&mut scene).await;
    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    waker.says("nobody saw how it ended").await;
    scene.mark().await;
    assert_eq!(scene.work.lines("runs"), 0);
    waker.quit().await.unwrap();
}

/// The waker died between the start and the write of the group. The next one cannot end the
/// run, so it says so and leaves the session alone.
#[tokio::test]
async fn a_run_with_an_unknown_group_holds_its_session() {
    let mut scene = Scene::new().await;
    let held = leaves_a_run_without_a_group(&mut scene).await;

    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    waker
        .says("a run from before is not over, and has to be ended by hand")
        .await;
    task(&mut scene.client, "t3", "pc/alice").await;
    waker.says("pc/alice: a run is not over").await;
    scene.mark().await;
    assert!(!waker.said().contains("nobody saw"));
    assert!(matches!(waker.quit().await, Ok(End::Quit)));
    assert_eq!(scene.work.lines("runs"), 0);
    drop(held);
}

/// The time of a run counts from its start, not from that of the waker that watches it.
#[tokio::test]
async fn the_time_of_a_run_from_before_counts_from_its_start() {
    let mut scene = Scene::new().await;
    dies_before_the_start(&mut scene).await;
    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    waker.says("nobody saw how it ended").await;
    waker.quit().await.unwrap();
    let names = scene.state.names("run-pc_alice-");
    let held = File::open(scene.state.0.join(&names[0])).unwrap();
    held.lock().unwrap();
    // This start was in 1970.
    write_start(&mut scene).await;

    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    scene.mark().await;
    drop(held);
    waker
        .says("pc/alice: the run failed: it took too long")
        .await;
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn an_agent_gets_no_ids_that_its_waker_was_started_with() {
    let script = "env > env; echo run >> runs";
    let scene = Scene::with(script).await;
    let _program = Program::start(scene.server, &scene.text, &scene.state);
    scene.runs(1).await;
    let env = scene.work.read("env");
    assert!(env.contains("HARBORMASTER_WAKER_TASK=t1\n"), "{env}");
    assert!(!env.contains("inherited"), "{env}");
}

/// The main program of a run ends with the waker in any case; what it started does not.
#[tokio::test]
async fn a_waker_that_ends_takes_all_that_its_runs_started_with_it() {
    let scene = Scene::with(&format!("{LEAVES_A_STUBBORN_ONE}; {WAITS}")).await;
    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    scene.runs(1).await;
    waker.says("started").await;
    assert!(matches!(waker.quit().await, Ok(End::Quit)));
    let inner = scene.work.0.join("inner");
    until("the end of the inner process", || !is_running(&inner)).await;
}

/// A waker that is asked to end takes its runs with it, as nobody would watch them. That
/// is no failure of the agent, so the next waker may start it at once.
#[tokio::test]
async fn a_waker_that_ends_takes_its_runs_with_it() {
    let scene = Scene::new().await;
    for run in 1..=2 {
        let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
        scene.runs(run).await;
        waker.says("started").await;
        assert!(matches!(waker.quit().await, Ok(End::Quit)));
        let pid = scene.work.0.join("pid");
        until("the end of the agent", || !is_running(&pid)).await;
    }
}

#[tokio::test]
async fn a_second_waker_with_the_same_folder_is_refused() {
    let scene = Scene::new().await;
    let first = Waker::start(scene.server, config(&scene.text), &scene.state);
    first.says("started").await;
    let second = Waker::start(scene.server, config(&scene.text), &scene.state);
    let ended = second.end().await;
    let error = ended.unwrap_err().to_string();
    assert!(error.contains("another waker"), "{error}");
    first.quit().await.unwrap();
}

/// The switch is off, but a run from before still has its limits.
#[tokio::test]
async fn a_stopped_waker_waits_for_a_run_from_before() {
    let mut scene = Scene::new().await;
    let program = Program::start(scene.server, &scene.text, &scene.state);
    scene.runs(1).await;
    until("the group on disk", || {
        scene.state.read("state").contains("group")
    })
    .await;
    program.kill();
    assert!(scene.client.cancel_task(SWITCH_TASK, 0).await.unwrap());
    let waker = Waker::start(scene.server, config(&scene.text), &scene.state);
    waker.says("stopped by the switch").await;
    assert!(is_running(&scene.work.0.join("pid")));
    scene.work.write("go", "");
    assert!(matches!(waker.end().await, Ok(End::Switch)));
}
