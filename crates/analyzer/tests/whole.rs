//! The whole path: a waker starts a scripted agent, the writer turns its stream
//! into a log, and the analyzer flags it. Neither of the two holds up the agent.

#![cfg(unix)]

use std::collections::HashSet;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use crewlog::{Store, connect};
use harbormaster::{Server, WriterQueue};
use harbormaster_atif_writer::{OsDisk, Watch};
use harbormaster_client::{Client, NewTask};
use harbormaster_waker::config::Config;
use harbormaster_waker::rules::SWITCH_TASK;
use harbormaster_waker::run::{End, run};
use serde_json::{Value, json};
use tokio::sync::oneshot;

const ANALYZER: &str = env!("CARGO_BIN_EXE_harbormaster-analyzer");
/// The time limit of every wait. Only a failure reaches it.
const LIMIT: Duration = Duration::from_secs(60);
/// Far over what the rest of the agent's run takes.
const SOON: Duration = Duration::from_secs(10);
const STREAMS: &str = "HARBORMASTER_WHOLE_TEST_STREAMS";
const LOGS: &str = "HARBORMASTER_WHOLE_TEST_LOGS";

/// Not a test of its own: the writer as a process that a test can kill. It does
/// what `harbormaster-atif-writer follow` does, whose program this package
/// cannot reach.
#[test]
fn writer_process() {
    let (Some(streams), Some(logs)) = (std::env::var_os(STREAMS), std::env::var_os(LOGS)) else {
        return;
    };
    let mut watch = Watch::open(Path::new(&streams), Path::new(&logs)).unwrap();
    let started = Instant::now();
    // It ends by itself if the test that started it is killed.
    while started.elapsed() < 2 * LIMIT {
        watch.look(&mut OsDisk, SystemTime::now());
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A process that is killed when the test is over, however it ends.
struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Scene {
    root: PathBuf,
    streams: PathBuf,
    logs: PathBuf,
    work: PathBuf,
}

impl Scene {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("whole-{name}"));
        let _ = fs::remove_dir_all(&root);
        let folders = ["streams", "logs", "work", "state"].map(|folder| root.join(folder));
        for folder in &folders {
            fs::create_dir_all(folder).unwrap();
            fs::set_permissions(folder, Permissions::from_mode(0o700)).unwrap();
        }
        let [streams, logs, work, _] = folders;
        Self {
            root,
            streams,
            logs,
            work,
        }
    }

    fn writer(&self) -> Program {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["writer_process", "--exact"])
            .env(STREAMS, &self.streams)
            .env(LOGS, &self.logs)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        Program(child)
    }

    /// What it prints is added to the file `printed`.
    fn analyzer(&self) -> Program {
        let printed = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("printed"))
            .unwrap();
        let child = Command::new(ANALYZER)
            .arg("follow")
            .arg(&self.logs)
            .stdin(Stdio::null())
            .stdout(printed)
            .spawn()
            .unwrap();
        Program(child)
    }

    /// The agent fails the same command twice, waits for the file `go`, and
    /// then fails it twice more and ends well.
    fn script(&self) {
        let init = json!({"type": "system", "subtype": "init", "cwd": "/work/app",
            "model": "example-model", "claude_code_version": "1.0.0"});
        let failure = |number: u32| {
            let id = format!("call-{number}");
            let call = json!({"type": "assistant", "message": {"id": format!("msg-{number}"),
                "content": [{"type": "tool_use", "id": id, "name": "Bash",
                    "input": {"command": "cargo test"}}]}});
            let result = json!({"type": "user", "message": {"role": "user",
                "content": [{"type": "tool_result", "tool_use_id": id,
                    "content": "1 test failed", "is_error": true}]}});
            format!("{call}\n{result}\n")
        };
        // Far more than a pipe holds: a reader that is gone must not matter.
        let more = json!({"type": "stream_event", "event": "x".repeat(1 << 20)});
        let result = json!({"type": "result", "subtype": "success", "is_error": false});
        let first = format!("{init}\n{}{}", failure(1), failure(2));
        let rest = format!("{more}\n{more}\n{}{}{result}\n", failure(3), failure(4));
        fs::write(self.work.join("first"), first).unwrap();
        fs::write(self.work.join("rest"), rest).unwrap();
    }

    /// Lets a waker run the agent once, calls `between` while the agent waits,
    /// and returns how long the run took to be over after that.
    async fn agent_run(&self, between: impl FnOnce()) -> Duration {
        self.script();
        let db = connect("turso://:memory:").await.unwrap();
        db.migrate().await.unwrap();
        let queue = WriterQueue::new(Arc::new(db));
        let server = Server::bind("127.0.0.1:0", queue).await.unwrap();
        let address = server.local_addr();
        tokio::spawn(server.serve());
        let mut client = Client::connect(address).await.unwrap();
        for (id, assignee) in [(SWITCH_TASK, "nobody"), ("t1", "pc/alice")] {
            let mut task = NewTask::new(id, "T", "person");
            task.assignee = Some(assignee.into());
            client.create_task(&task).await.unwrap();
        }
        let text = format!(
            "streams = {}\n[pc/alice]\nprogram = /bin/sh\narg = -c\n\
             arg = cat first; while [ -e $PWD ] && [ ! -e go ]; do sleep 0.1; done; cat rest\n\
             dir = {}\nstream = claude\nstarts-per-task = 1\n",
            self.streams.display(),
            self.work.display()
        );
        let mut config = Config::parse(&text).unwrap();
        config.poll = Duration::from_millis(20);
        let state = self.root.join("state");
        let (says, said) = mpsc::channel();
        let (quit, asked) = oneshot::channel::<()>();
        let waker = tokio::spawn(async move {
            let say = |line: &str| {
                let _ = says.send(line.to_owned());
            };
            let asked = async {
                let _ = asked.await;
            };
            run(address, &config, &state, say, asked).await
        });

        until("a log with the first failures", || {
            self.log().matches("cargo test").count() >= 2
        })
        .await;
        between();
        fs::write(self.work.join("go"), "").unwrap();
        let went_on = Instant::now();
        until("the end of the run", || {
            said.try_iter()
                .any(|line| line.contains("pc/alice: the run is over"))
        })
        .await;
        let took = went_on.elapsed();
        let _ = quit.send(());
        let ended = tokio::time::timeout(LIMIT, waker).await.unwrap().unwrap();
        assert!(matches!(ended, Ok(End::Quit)), "{ended:?}");
        took
    }

    /// The file of this name in the folder of the one run.
    fn of_run(&self, folders: &Path, name: &str) -> String {
        let run = fs::read_dir(folders)
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| entry.path().is_dir());
        run.and_then(|run| fs::read_to_string(run.path().join(name)).ok())
            .unwrap_or_default()
    }

    fn log(&self) -> String {
        self.of_run(&self.logs, "log.atif-e.jsonl")
    }

    fn flags(&self) -> String {
        self.of_run(&self.logs, "flags.jsonl")
    }

    fn run_folders(&self) -> usize {
        fs::read_dir(&self.streams).unwrap().count()
    }

    fn log_is_ended(&self) -> bool {
        self.log().contains(r#""status":"completed""#)
    }

    /// The writer keeps the raw files of a run beside its log.
    fn raw_is_kept(&self) {
        assert_eq!(self.run_folders(), 1);
        for name in ["stream.jsonl", "about.json", "end.json"] {
            assert!(!self.of_run(&self.streams, name).is_empty(), "{name}");
        }
    }

    /// Waits for the end of the analyzer's work and checks what is left.
    async fn is_flagged_once(&self) {
        until("the flags of the ended run", || {
            self.flags().ends_with("{\"done\":true}\n")
        })
        .await;
        until("an ended log", || self.log_is_ended()).await;
        self.raw_is_kept();
        let flags: Vec<Value> = self
            .flags()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|record| !record["flag"].is_null())
            .collect();
        assert_eq!(flags.len(), 1, "{flags:?}");
        assert_eq!(flags[0]["flag"], "repeat-failure");
        assert_eq!(flags[0]["count"], 4);
        assert_eq!(flags[0]["command"], "cargo test");
        let log = self.log();
        assert!(log.contains(r#""status":"completed""#));
        let ids: Vec<Value> = log
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .map(|record| record["event"]["event_id"].clone())
            .filter(|id| !id.is_null())
            .collect();
        let once: HashSet<String> = ids.iter().map(Value::to_string).collect();
        assert!(!ids.is_empty(), "{log}");
        assert_eq!(once.len(), ids.len(), "{log}");
        let printed = fs::read_to_string(self.root.join("printed")).unwrap();
        assert_eq!(printed.matches("repeat-failure").count(), 1, "{printed}");
        assert!(!printed.contains("cargo"), "{printed}");
    }
}

async fn until(what: &str, mut is_so: impl FnMut() -> bool) {
    let wait = async {
        while !is_so() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    assert!(
        tokio::time::timeout(LIMIT, wait).await.is_ok(),
        "waited too long for {what}"
    );
}

#[tokio::test]
async fn a_command_that_fails_four_times_is_flagged_once() {
    let scene = Scene::new("flagged");
    let _writer = scene.writer();
    let _analyzer = scene.analyzer();

    let took = scene.agent_run(|| {}).await;

    assert!(took < SOON, "{took:?}");
    scene.is_flagged_once().await;
}

#[tokio::test]
async fn a_run_ends_as_well_and_as_fast_with_the_writer_killed() {
    let scene = Scene::new("no-writer");
    let writer = scene.writer();
    let _analyzer = scene.analyzer();

    let took = scene.agent_run(|| drop(writer)).await;

    assert!(took < SOON, "{took:?}");
    let end = scene.of_run(&scene.streams, "end.json");
    assert!(
        end.contains(r#""outcome":"completed","cut":false"#),
        "{end}"
    );
    assert!(!scene.flags().contains("repeat-failure"));

    // A writer that is started again catches up.
    let _writer = scene.writer();
    scene.is_flagged_once().await;
}

#[tokio::test]
async fn a_run_ends_as_well_and_as_fast_with_the_analyzer_killed() {
    let scene = Scene::new("no-analyzer");
    let _writer = scene.writer();
    let analyzer = scene.analyzer();

    let took = scene.agent_run(|| drop(analyzer)).await;

    assert!(took < SOON, "{took:?}");
    until("an ended log", || scene.log_is_ended()).await;
    assert!(!scene.flags().contains("repeat-failure"));

    let _analyzer = scene.analyzer();
    scene.is_flagged_once().await;
}
