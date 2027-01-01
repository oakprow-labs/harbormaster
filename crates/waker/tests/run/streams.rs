//! Keeping the stream of a run, within limits.

use std::fs::{self, File, TryLockError};
use std::net::SocketAddr;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use harbormaster_waker::run::{End, RunError};
use serde_json::Value;

use crate::place::{Folder, Waker, board, config, is_running, shell, task, until};
use crate::restart::Program;

const MIB: u64 = 1 << 20;

/// The most that is kept of one stream, and the room that one more run needs.
const MOST_STREAM: u64 = 32 * MIB;

/// A session that keeps its stream.
fn streamed(name: &str, work: &Folder, script: &str) -> String {
    shell(name, work, script) + "stream = claude\nstarts-per-task = 1\n"
}

fn keeping(streams: &Path, sessions: &str) -> String {
    format!("streams = {}\n{sessions}", streams.display())
}

/// The one folder in `streams` whose name starts with `start`.
fn run_folder(streams: &Folder, start: &str) -> PathBuf {
    let names = streams.names(start);
    assert_eq!(names.len(), 1, "{names:?}");
    streams.0.join(&names[0])
}

/// The name of the folder of a run of `pc/{name}` that started at `start`.
fn old(name: &str, start: u64) -> String {
    format!("pc_{name}-{}-{start}", "0".repeat(32))
}

/// A folder as a run that is over leaves it, with a stream of this length.
fn plant(streams: &Folder, name: &str, bytes: u64) {
    let folder = streams.0.join(name);
    fs::create_dir(&folder).unwrap();
    let file = File::create(folder.join("stream.jsonl")).unwrap();
    file.set_len(bytes).unwrap();
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Runs one session that keeps its stream, until its run is over.
async fn one_run(streams: &Folder, work: &Folder, state: &Folder, script: &str) -> String {
    let (server, mut client) = board().await;
    let text = keeping(&streams.0, &streamed("pc/alice", work, script));
    let waker = Waker::start(server, config(&text), state);
    task(&mut client, "t1", "pc/alice").await;
    waker.says("pc/alice: the run is over").await;
    let said = waker.said();
    assert!(matches!(waker.quit().await, Ok(End::Quit)));
    said
}

#[tokio::test]
async fn the_output_goes_to_the_stream_and_the_errors_to_the_log() {
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    one_run(&streams, &work, &state, "echo out; echo err >&2; echo more").await;
    let folder = run_folder(&streams, "pc_alice-");
    let read = |name: &str| fs::read_to_string(folder.join(name)).unwrap();
    assert_eq!(read("stream.jsonl"), "out\nmore\n");
    let logs = state.names("output-");
    assert_eq!(state.read(&logs[0]), "err\n");

    assert_eq!(mode(&folder), 0o700);
    for name in ["about.json", "stream.jsonl"] {
        assert_eq!(mode(&folder.join(name)), 0o600, "{name}");
    }
    let about: Value = serde_json::from_str(&read("about.json")).unwrap();
    let run_id = folder.file_name().unwrap().to_str().unwrap();
    assert_eq!(about["format"], 1);
    assert_eq!(about["run_id"], run_id);
    assert_eq!(about["session"], "pc/alice");
    assert_eq!(about["stream"], "claude");
    assert_eq!(about["work_folder"], work.0.to_str().unwrap());
    assert_eq!(about["task"], "t1");
    assert!(about.get("note").is_none(), "{about}");
    let started = about["started"].as_u64().unwrap();
    assert!(run_id.ends_with(&format!("-{started}")), "{run_id}");
    // The time limit, and the grace to end.
    assert_eq!(about["latest_end"], started + 3600 + 5);
    let lock = &state.names("run-")[0];
    let session_file = lock.strip_prefix("run-").unwrap().strip_suffix(".lock");
    assert_eq!(run_id, format!("{}-{started}", session_file.unwrap()));
}

#[tokio::test]
async fn long_lines_stay_whole_with_errors_in_between() {
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    let script = "l=$(head -c 19999 /dev/zero | tr '\\0' x); i=0; \
                  while [ $i -lt 200 ]; do echo $l; echo e$i >&2; i=$((i+1)); done";
    one_run(&streams, &work, &state, script).await;
    let stream = fs::read_to_string(run_folder(&streams, "pc_alice-").join("stream.jsonl"));
    let stream = stream.unwrap();
    assert_eq!(stream.len(), 200 * 20_000);
    let line = "x".repeat(19_999);
    assert!(stream.lines().all(|other| other == line));
    let errors: String = (0..200).map(|i| format!("e{i}\n")).collect();
    assert_eq!(state.read(&state.names("output-")[0]), errors);
}

/// On macOS `/dev/fd/0` is not the same file as the one it was opened from, for `test -ef`.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_input_of_the_agent_is_still_the_locked_file() {
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    let script = format!(
        "[ /dev/fd/0 -ef {}/run-*.lock ] && echo locked; [ -p /dev/fd/1 ] && echo pipe; \
         [ -S /dev/fd/2 ] && echo socket; [ -e /dev/fd/3 ] || echo closed",
        state.0.display()
    );
    one_run(&streams, &work, &state, &script).await;
    let stream = run_folder(&streams, "pc_alice-").join("stream.jsonl");
    let said = fs::read_to_string(stream).unwrap();
    assert_eq!(said, "locked\npipe\nsocket\nclosed\n");
}

#[tokio::test]
async fn an_agent_with_a_stream_has_a_pipe_a_socket_and_no_other_open_file() {
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    let script = "[ -p /dev/fd/1 ] && echo pipe; [ -S /dev/fd/2 ] && echo socket; \
                  [ -e /dev/fd/3 ] || echo closed";
    one_run(&streams, &work, &state, script).await;
    let stream = run_folder(&streams, "pc_alice-").join("stream.jsonl");
    assert_eq!(
        fs::read_to_string(stream).unwrap(),
        "pipe\nsocket\nclosed\n"
    );
}

/// Its waker is dead, so only the agent can have the lock. It has it as its input and
/// nowhere else: the lock is gone as soon as the agent, which goes on, lets go of its input.
#[tokio::test]
async fn the_lock_of_a_run_is_held_by_the_input_of_its_agent_alone() {
    let waits = |name| format!("while [ -e $PWD ] && [ ! -e {name} ]; do sleep 0.1; done");
    let script = format!(
        "echo $$ > pid; {}; read -r line; echo \"$line\" > line; exec < /dev/null; \
         touch let-go; {}",
        waits("read"),
        waits("go")
    );
    for has_stream in [false, true] {
        let (server, mut client) = board().await;
        let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
        let session = if has_stream {
            streamed("pc/alice", &work, &script)
        } else {
            shell("pc/alice", &work, &script)
        };
        let program = Program::start(server, &keeping(&streams.0, &session), &state);
        task(&mut client, "t1", "pc/alice").await;
        until("the agent", || work.lines("pid") == 1).await;
        program.kill();
        assert_eq!(streams.names("").len(), usize::from(has_stream));

        let path = state.0.join(&state.names("run-")[0]);
        fs::write(&path, "only in this file\n").unwrap();
        let second = File::open(path).unwrap();
        let taken = second.try_lock();
        assert!(matches!(taken, Err(TryLockError::WouldBlock)), "{taken:?}");

        work.write("read", "");
        until("the agent without its input", || {
            work.0.join("let-go").exists()
        })
        .await;
        assert_eq!(work.read("line"), "only in this file\n");
        until("the free lock", || second.try_lock().is_ok()).await;
        let pid = work.0.join("pid");
        assert!(is_running(&pid));
        work.write("go", "");
        until("the end of the agent", || !is_running(&pid)).await;
    }
}

#[tokio::test]
async fn the_stream_has_a_limit_and_the_agent_goes_on() {
    let (server, mut client) = board().await;
    let (streams, state) = (Folder::new(), Folder::new());
    let cases = [
        ("under", MOST_STREAM - 1),
        ("at", MOST_STREAM),
        ("over", MOST_STREAM + 1),
        ("far", MOST_STREAM + 3 * MIB),
    ];
    let works: Vec<_> = cases.iter().map(|_| Folder::new()).collect();
    let mut sessions = String::new();
    for ((name, bytes), work) in cases.iter().zip(&works) {
        let script = format!("head -c {bytes} /dev/zero; touch done");
        sessions += &streamed(&format!("pc/{name}"), work, &script);
    }
    let waker = Waker::start(server, config(&keeping(&streams.0, &sessions)), &state);
    for (name, _) in cases {
        task(&mut client, name, &format!("pc/{name}")).await;
    }
    waker.says_times("the run is over", cases.len()).await;
    for ((name, bytes), work) in cases.iter().zip(&works) {
        let stream = run_folder(&streams, &format!("pc_{name}-")).join("stream.jsonl");
        let stream = fs::read(stream).unwrap();
        assert_eq!(stream.len() as u64, (*bytes).min(MOST_STREAM), "{name}");
        assert!(stream.iter().all(|byte| *byte == 0), "{name}");
        assert!(work.0.join("done").exists(), "{name}");
    }
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn the_errors_keep_the_limit_of_the_output_log() {
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    let script = "head -c 3000000 /dev/zero >&2; echo out";
    one_run(&streams, &work, &state, script).await;
    let log = fs::read(state.0.join(&state.names("output-")[0])).unwrap();
    assert!(log.ends_with(b"left out]\n"));
    assert!((MIB..MIB + 100).contains(&(log.len() as u64)));
    let stream = run_folder(&streams, "pc_alice-").join("stream.jsonl");
    assert_eq!(fs::read_to_string(stream).unwrap(), "out\n");
}

#[tokio::test]
async fn a_streams_folder_that_cannot_be_used_stops_no_agent() {
    let alice = Folder::new();
    // A file where the folder should be, and no folder at all.
    alice.write("file", "");
    for streams in [alice.0.join("file"), alice.0.join("nowhere")] {
        let (server, mut client) = board().await;
        let (state, bob) = (Folder::new(), Folder::new());
        let waits = "while [ -e $PWD ] && [ ! -e go ]; do sleep 0.1; done";
        let sessions = shell("pc/bob", &bob, waits)
            + "starts-per-task = 1\n"
            + &streamed("pc/alice", &alice, "echo out; echo err >&2");
        let waker = Waker::start(server, config(&keeping(&streams, &sessions)), &state);
        task(&mut client, "t1", "pc/bob").await;
        until("the group of bob on disk", || {
            state.read("state").contains("group")
        })
        .await;
        task(&mut client, "t2", "pc/alice").await;
        waker.says("pc/alice: the run is over").await;
        bob.write("go", "");
        waker.says("pc/bob: the run is over").await;
        let said = waker.said();
        assert_eq!(said.matches("without a stream").count(), 1, "{said}");
        // As today: both in the log.
        let logs = state.names("output-pc_alice");
        assert_eq!(state.read(&logs[0]), "out\nerr\n");
        assert!(matches!(waker.quit().await, Ok(End::Quit)));
    }
    assert!(!alice.0.join("nowhere").exists());
}

#[tokio::test]
async fn a_program_that_cannot_start_leaves_no_run_folder() {
    let (server, mut client) = board().await;
    let (streams, state) = (Folder::new(), Folder::new());
    let session = "[pc/alice]\nprogram = /nowhere/agent\nstream = claude\n";
    let waker = Waker::start(server, config(&keeping(&streams.0, session)), &state);
    task(&mut client, "t1", "pc/alice").await;
    waker.says("the run failed: could not start").await;
    assert!(streams.names("").is_empty());
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn why_the_shell_could_not_start_the_program_is_in_the_log() {
    let (server, mut client) = board().await;
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    work.write("agent", "#!/nowhere/shell\n");
    let agent = work.0.join("agent");
    fs::set_permissions(&agent, PermissionsExt::from_mode(0o700)).unwrap();
    let session = format!(
        "[pc/alice]\nprogram = {}\nstream = claude\n",
        agent.display()
    );
    let waker = Waker::start(server, config(&keeping(&streams.0, &session)), &state);
    task(&mut client, "t1", "pc/alice").await;
    waker.says("could not start, or ended as if").await;
    let logs = state.names("output-");
    assert!(state.read(&logs[0]).contains("agent"), "{logs:?}");
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn a_hundred_folders_are_the_most_and_the_oldest_goes_first() {
    for (planted, removed) in [(99_u64, false), (100, true)] {
        let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
        // By number 9 is before 10, and by text it is not.
        for start in 9..9 + planted {
            plant(&streams, &old("old", start), 0);
        }
        one_run(&streams, &work, &state, "echo out").await;
        assert_eq!(streams.names("pc_alice-").len(), 1);
        assert_eq!(!streams.0.join(old("old", 9)).exists(), removed);
        assert!(streams.0.join(old("old", 10)).exists());
        assert_eq!(streams.names("").len(), 100);
    }
}

#[tokio::test]
async fn one_more_run_has_to_fit_in_the_total() {
    for (more, removed) in [(0, false), (1, true)] {
        let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
        for start in 1..=6 {
            plant(&streams, &old("old", start), MOST_STREAM);
        }
        plant(&streams, &old("old", 7), MOST_STREAM + more);
        one_run(&streams, &work, &state, "echo out").await;
        assert_eq!(streams.names("pc_alice-").len(), 1);
        assert_eq!(!streams.0.join(old("old", 1)).exists(), removed);
        assert_eq!(streams.names("pc_old-").len(), 7 - usize::from(removed));
    }
}

#[tokio::test]
async fn a_run_that_goes_on_is_never_removed() {
    let (server, mut client) = board().await;
    let (streams, state) = (Folder::new(), Folder::new());
    let (long, work) = (Folder::new(), Folder::new());
    let waits = "echo here; while [ -e $PWD ] && [ ! -e go ]; do sleep 0.1; done";
    let sessions = streamed("pc/long", &long, waits) + &streamed("pc/alice", &work, "echo out");
    let waker = Waker::start(server, config(&keeping(&streams.0, &sessions)), &state);
    task(&mut client, "t1", "pc/long").await;
    until("the stream of the long run", || {
        let names = streams.names("pc_long-");
        names.len() == 1 && streams.read(&format!("{}/stream.jsonl", names[0])) == "here\n"
    })
    .await;
    // All newer than the run that goes on.
    for start in 0..7 {
        plant(&streams, &old("old", 9_000_000_000 + start), MOST_STREAM);
    }
    task(&mut client, "t2", "pc/alice").await;
    waker.says("pc/alice: the run is over").await;
    assert_eq!(streams.names("pc_long-").len(), 1);
    assert_eq!(streams.names("pc_alice-").len(), 1);
    assert_eq!(streams.names("pc_old-").len(), 6);
    assert!(!streams.0.join(old("old", 9_000_000_000)).exists());
    long.write("go", "");
    waker.says("pc/long: the run is over").await;
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn removal_leaves_unknown_names_and_links_alone() {
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    let other = Folder::new();
    plant(&other, &old("target", 1), MIB);
    let target = other.0.join(old("target", 1));
    symlink(&target, streams.0.join(old("link", 1))).unwrap();
    let inside = streams.0.join(old("old", 2));
    fs::create_dir(&inside).unwrap();
    symlink(target.join("stream.jsonl"), inside.join("stream.jsonl")).unwrap();
    fs::write(inside.join("about.json"), "{}").unwrap();
    fs::write(inside.join("end.json"), "{}").unwrap();
    plant(&streams, &old("old", 3), 0);
    let mixed = streams.0.join(old("old", 3));
    fs::write(mixed.join("notes"), "mine").unwrap();
    fs::create_dir(mixed.join("about.json")).unwrap();
    plant(&streams, "notes", 300 * MIB);
    // One digit short of a hash.
    let short = format!("pc_old-{}-4", "0".repeat(31));
    plant(&streams, &short, 300 * MIB);
    plant(&streams, &old("old", 5), 256 * MIB);
    streams.write(&old("old", 6), "a file");

    one_run(&streams, &work, &state, "echo out").await;

    assert_eq!(streams.names("pc_alice-").len(), 1);
    assert!(!streams.0.join(old("old", 5)).exists());
    assert!(fs::symlink_metadata(streams.0.join(old("link", 1))).is_ok());
    assert_eq!(
        fs::metadata(target.join("stream.jsonl")).unwrap().len(),
        MIB
    );
    assert!(fs::symlink_metadata(inside.join("stream.jsonl")).is_ok());
    assert!(!inside.join("about.json").exists() && !inside.join("end.json").exists());
    assert_eq!(fs::read_to_string(mixed.join("notes")).unwrap(), "mine");
    assert!(mixed.join("about.json").is_dir());
    for name in ["notes", &short] {
        assert!(streams.0.join(name).join("stream.jsonl").exists(), "{name}");
    }
    assert_eq!(streams.read(&old("old", 6)), "a file");
}

#[tokio::test]
async fn a_run_that_cannot_fit_keeps_no_stream() {
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    for start in 1..=100 {
        let name = old("old", start);
        plant(&streams, &name, 0);
        streams.write(&format!("{name}/mine"), "");
    }
    let said = one_run(&streams, &work, &state, "echo out").await;
    assert_eq!(said.matches("without a stream").count(), 1, "{said}");
    assert!(streams.names("pc_alice-").is_empty());
    assert_eq!(state.read(&state.names("output-")[0]), "out\n");
}

#[tokio::test]
async fn streams_in_the_folder_of_the_state_are_refused() {
    let (server, _client) = board().await;
    let (state, work, other) = (Folder::new(), Folder::new(), Folder::new());
    fs::create_dir(state.0.join("raw")).unwrap();
    symlink(&state.0, other.0.join("link")).unwrap();
    let session = streamed("pc/alice", &work, "touch started");
    for streams in [
        state.0.clone(),
        state.0.join("raw"),
        state.0.join("not-yet/there"),
        other.0.join("link"),
        other.0.join("link/raw"),
    ] {
        let text = keeping(&streams, &session);
        let ended = Waker::start(server, config(&text), &state).end().await;
        assert!(matches!(ended, Err(RunError::Streams(_))), "{ended:?}");
    }
    // A name that only starts like the state folder.
    let beside = PathBuf::from(format!("{}-raw", state.0.display()));
    let text = keeping(&beside, &session);
    let waker = Waker::start(server, config(&text), &state);
    assert!(matches!(waker.quit().await, Ok(End::Quit)));
}

/// It may still grow to the limit of one stream, however little it has printed so far.
#[tokio::test]
async fn a_run_that_goes_on_counts_as_a_full_stream() {
    for (more, removed) in [(0, false), (1, true)] {
        let (server, mut client) = board().await;
        let (streams, state) = (Folder::new(), Folder::new());
        let (long, work) = (Folder::new(), Folder::new());
        let waits = "echo here; while [ -e $PWD ] && [ ! -e go ]; do sleep 0.1; done";
        let sessions = streamed("pc/long", &long, waits) + &streamed("pc/alice", &work, "echo out");
        let waker = Waker::start(server, config(&keeping(&streams.0, &sessions)), &state);
        task(&mut client, "t1", "pc/long").await;
        until("the stream of the long run", || {
            let names = streams.names("pc_long-");
            names.len() == 1 && streams.read(&format!("{}/stream.jsonl", names[0])) == "here\n"
        })
        .await;
        for start in 1..=5 {
            plant(&streams, &old("old", start), MOST_STREAM);
        }
        plant(&streams, &old("old", 6), MOST_STREAM + more);
        task(&mut client, "t2", "pc/alice").await;
        waker.says("pc/alice: the run is over").await;
        assert_eq!(!streams.0.join(old("old", 1)).exists(), removed);
        assert_eq!(streams.names("pc_old-").len(), 6 - usize::from(removed));
        long.write("go", "");
        waker.says("pc/long: the run is over").await;
        waker.quit().await.unwrap();
    }
}

/// A waker that cannot write a file beyond a few KiB, as on a disk that is full.
fn with_small_files(server: SocketAddr, text: &str, folder: &Folder) -> Program {
    folder.write("config", &format!("poll-seconds = 2\n{text}"));
    let said = File::create(folder.0.join("said")).unwrap();
    let child = Command::new("/bin/sh")
        .args(["-c", r#"trap '' XFSZ; ulimit -f 64; exec "$@""#, "sh"])
        .arg(env!("CARGO_BIN_EXE_harbormaster-waker"))
        .args(["run", &server.to_string()])
        .args([folder.0.join("config"), folder.0.clone()])
        .stdin(Stdio::null())
        .stderr(said)
        .spawn()
        .unwrap();
    Program(child)
}

#[tokio::test]
async fn a_stream_that_could_not_be_written_whole_is_said() {
    // Something that left the group keeps the output open, so its end is never seen.
    let leaves = "; setsid sleep 30 </dev/null & echo $! > left; sleep 0.5";
    let mut cases = vec![""];
    if cfg!(target_os = "linux") {
        cases.push(leaves);
    }
    for after in cases {
        let (server, mut client) = board().await;
        let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
        let script = format!("head -c 1000000 /dev/zero{after}");
        let text = keeping(&streams.0, &streamed("pc/alice", &work, &script));
        let _waker = with_small_files(server, &text, &state);
        task(&mut client, "t1", "pc/alice").await;
        until("the end of the run", || {
            state.read("said").contains("pc/alice: the run is over")
        })
        .await;
        if !after.is_empty() {
            let left = work.read("left");
            let sent = Command::new("kill").arg(left.trim()).status();
            assert!(sent.unwrap().success());
        }
        let said = state.read("said");
        let line = "pc/alice: the stream is not whole: ";
        assert_eq!(said.matches(line).count(), 1, "{after:?}: {said}");
    }
}

/// Its session is not in the config of the next waker, which still sees it going on.
#[tokio::test]
async fn a_run_of_a_waker_that_was_killed_is_not_removed() {
    let (server, mut client) = board().await;
    let (streams, state) = (Folder::new(), Folder::new());
    let (long, work) = (Folder::new(), Folder::new());
    let waits = "while [ -e $PWD ] && [ ! -e go ]; do sleep 0.1; done";
    let text = keeping(&streams.0, &streamed("pc/long", &long, waits));
    let program = Program::start(server, &text, &state);
    task(&mut client, "t1", "pc/long").await;
    until("the group on disk", || {
        state.read("state").contains("group")
    })
    .await;
    program.kill();
    let kept = run_folder(&streams, "pc_long-");
    // All newer than the run that goes on.
    for start in 0..7 {
        plant(&streams, &old("old", 9_000_000_000 + start), MOST_STREAM);
    }
    let text = keeping(&streams.0, &streamed("pc/alice", &work, "echo out"));
    let waker = Waker::start(server, config(&text), &state);
    task(&mut client, "t2", "pc/alice").await;
    waker.says("pc/alice: the run is over").await;
    assert!(kept.join("stream.jsonl").exists());
    assert_eq!(streams.names("pc_old-").len(), 6);
    long.write("go", "");
    waker.says("nobody saw how it ended").await;
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn a_dry_run_refuses_streams_in_the_folder_of_the_state() {
    let (state, work) = (Folder::new(), Folder::new());
    let session = streamed("pc/alice", &work, "touch started");
    state.write("config", &keeping(&state.0.join("raw"), &session));
    let folder = state.0.clone();
    let run = move || {
        Command::new(env!("CARGO_BIN_EXE_harbormaster-waker"))
            .args(["run", "--dry-run", "127.0.0.1:9"])
            .args([folder.join("config"), folder])
            .output()
            .unwrap()
    };
    let output = tokio::task::spawn_blocking(run).await.unwrap();
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success());
    assert!(said.contains("`streams` cannot be"), "{said}");
}

#[tokio::test]
async fn a_streams_folder_that_becomes_a_link_to_the_state_gets_nothing() {
    let (server, mut client) = board().await;
    let (state, other) = (Folder::new(), Folder::new());
    let (first, work) = (Folder::new(), Folder::new());
    let (streams, raw) = (other.0.join("streams"), state.0.join("raw"));
    fs::create_dir(&streams).unwrap();
    fs::create_dir(&raw).unwrap();
    let sessions = shell("pc/bob", &first, "echo run")
        + "starts-per-task = 1\n"
        + &streamed("pc/alice", &work, "echo out");
    let waker = Waker::start(server, config(&keeping(&streams, &sessions)), &state);
    // The waker has looked at the folder by now.
    task(&mut client, "t1", "pc/bob").await;
    waker.says("pc/bob: the run is over").await;
    fs::remove_dir(&streams).unwrap();
    symlink(&raw, &streams).unwrap();
    task(&mut client, "t2", "pc/alice").await;
    waker.says("pc/alice: the run is over").await;
    let said = waker.said();
    assert_eq!(said.matches("without a stream").count(), 1, "{said}");
    assert_eq!(fs::read_dir(&raw).unwrap().count(), 0);
    waker.quit().await.unwrap();
}

/// What `end.json` in this run folder says.
fn end_of(folder: &Path) -> Value {
    let text = fs::read_to_string(folder.join("end.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn end(outcome: &str, cut: bool) -> Value {
    serde_json::json!({"format": 1, "outcome": outcome, "cut": cut})
}

fn names_in(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A script that says `here` and goes on until there is a file `go` in its folder.
const WAITS: &str = "echo here; while [ -e $PWD ] && [ ! -e go ]; do sleep 0.1; done";

/// Waits until the run of `pc/{name}` has said `here`, and gives its folder.
async fn going(streams: &Folder, name: &str) -> PathBuf {
    let start = format!("pc_{name}-");
    until("the stream of the run", || {
        let names = streams.names(&start);
        names.len() == 1 && streams.read(&format!("{}/stream.jsonl", names[0])) == "here\n"
    })
    .await;
    run_folder(streams, &start)
}

#[tokio::test]
async fn a_good_and_a_bad_end_are_written_beside_the_stream() {
    for (script, outcome) in [("echo out", "completed"), ("echo out; exit 3", "failed")] {
        let (server, mut client) = board().await;
        let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
        let text = keeping(&streams.0, &streamed("pc/alice", &work, script));
        let waker = Waker::start(server, config(&text), &state);
        task(&mut client, "t1", "pc/alice").await;
        waker.says("pc/alice: the run ").await;
        let folder = run_folder(&streams, "pc_alice-");
        assert_eq!(end_of(&folder), end(outcome, false));
        assert_eq!(mode(&folder.join("end.json")), 0o600);
        let names = names_in(&folder);
        assert_eq!(names, ["about.json", "end.json", "stream.jsonl"]);
        waker.quit().await.unwrap();
    }
}

#[tokio::test]
async fn a_run_that_takes_too_long_has_failed() {
    let (server, mut client) = board().await;
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    let text = keeping(&streams.0, &streamed("pc/alice", &work, WAITS));
    let mut config = config(&text);
    config.sessions[0].limits.run_time = Duration::from_secs(3);
    let waker = Waker::start(server, config, &state);
    task(&mut client, "t1", "pc/alice").await;
    waker.says("the run failed: it took too long").await;
    let folder = run_folder(&streams, "pc_alice-");
    assert_eq!(end_of(&folder), end("failed", false));
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn a_run_that_the_waker_ends_as_it_ends_is_cancelled() {
    let (server, mut client) = board().await;
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    let text = keeping(&streams.0, &streamed("pc/alice", &work, WAITS));
    let waker = Waker::start(server, config(&text), &state);
    task(&mut client, "t1", "pc/alice").await;
    let folder = going(&streams, "alice").await;
    assert!(!folder.join("end.json").exists());
    assert!(matches!(waker.quit().await, Ok(End::Quit)));
    assert_eq!(end_of(&folder), end("cancelled", false));
}

#[tokio::test]
async fn an_end_says_that_the_stream_reached_its_limit() {
    for (bytes, cut) in [(MOST_STREAM, false), (MOST_STREAM + 1, true)] {
        let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
        let script = format!("head -c {bytes} /dev/zero");
        one_run(&streams, &work, &state, &script).await;
        let folder = run_folder(&streams, "pc_alice-");
        assert_eq!(end_of(&folder), end("completed", cut), "{bytes}");
    }
}

#[tokio::test]
async fn an_end_says_that_a_write_of_the_stream_failed() {
    let (server, mut client) = board().await;
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    let script = "head -c 1000000 /dev/zero";
    let text = keeping(&streams.0, &streamed("pc/alice", &work, script));
    let _waker = with_small_files(server, &text, &state);
    task(&mut client, "t1", "pc/alice").await;
    until("the end of the run", || {
        state.read("said").contains("pc/alice: the run is over")
    })
    .await;
    let folder = run_folder(&streams, "pc_alice-");
    assert_eq!(end_of(&folder), end("completed", true));
}

/// Something that left the group keeps the output open, and may write after the run.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_end_comes_after_the_last_byte_of_the_stream() {
    let cases = [
        // It writes soon after the run, while the output is still read.
        (
            "setsid sh -c 'sleep 0.8; echo late' </dev/null & sleep 0.5",
            "late\n",
            false,
        ),
        // It holds on to the errors only, so the stream is whole.
        (
            "setsid sleep 30 </dev/null >/dev/null & echo $! > left; sleep 0.5; echo out",
            "out\n",
            false,
        ),
        // It does not let go, so the reading is stopped.
        (
            "setsid sleep 30 </dev/null & echo $! > left; sleep 0.5",
            "",
            true,
        ),
    ];
    for (script, said, cut) in cases {
        let (server, mut client) = board().await;
        let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
        let text = keeping(&streams.0, &streamed("pc/alice", &work, script));
        let waker = Waker::start(server, config(&text), &state);
        task(&mut client, "t1", "pc/alice").await;
        until("the end of the run", || {
            let names = streams.names("pc_alice-");
            names.len() == 1 && streams.0.join(&names[0]).join("end.json").exists()
        })
        .await;
        let folder = run_folder(&streams, "pc_alice-");
        let stream = fs::read_to_string(folder.join("stream.jsonl")).unwrap();
        let left = work.read("left");
        if !left.is_empty() {
            let sent = Command::new("kill").arg(left.trim()).status();
            assert!(sent.unwrap().success());
        }
        assert_eq!(stream, said, "{script}");
        assert_eq!(end_of(&folder), end("completed", cut), "{script}");
        waker.quit().await.unwrap();
    }
}

#[tokio::test]
async fn a_run_folder_that_vanished_does_not_matter() {
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    let script = format!("rm -r {}/pc_alice-*", streams.0.display());
    let said = one_run(&streams, &work, &state, &script).await;
    assert!(!said.contains("not written"), "{said}");
    assert!(streams.names("").is_empty());
}

#[tokio::test]
async fn an_end_that_cannot_be_written_is_said_and_stops_nothing() {
    let (server, mut client) = board().await;
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    let script = format!("mkdir $(echo {}/pc_alice-*)/end.json", streams.0.display());
    let text = keeping(&streams.0, &streamed("pc/alice", &work, &script));
    let waker = Waker::start(server, config(&text), &state);
    task(&mut client, "t1", "pc/alice").await;
    waker.says("pc/alice: the run is over").await;
    let said = waker.said();
    let line = "pc/alice: the end of the run is not written: ";
    assert_eq!(said.matches(line).count(), 1, "{said}");
    let folder = run_folder(&streams, "pc_alice-");
    let names = names_in(&folder);
    assert_eq!(names, ["about.json", "end.json", "stream.jsonl"]);
    assert!(matches!(waker.quit().await, Ok(End::Quit)));
}

/// The next waker did not see the end, whether the run ended before it started or after.
#[tokio::test]
async fn a_run_of_a_killed_waker_is_lost() {
    for ends_first in [false, true] {
        let (server, mut client) = board().await;
        let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
        let text = keeping(&streams.0, &streamed("pc/alice", &work, WAITS));
        let program = Program::start(server, &text, &state);
        task(&mut client, "t1", "pc/alice").await;
        let folder = going(&streams, "alice").await;
        until("the group on disk", || {
            state.read("state").contains("group")
        })
        .await;
        program.kill();
        // An older run of the session, whose end nobody wrote either.
        let name = folder.file_name().unwrap().to_str().unwrap();
        let (session, _) = name.rsplit_once('-').unwrap();
        let older = format!("{session}-1");
        plant(&streams, &older, 0);
        // As a waker leaves it that dies while it writes.
        fs::write(folder.join("end.json.new"), "{").unwrap();
        if ends_first {
            work.write("go", "");
            // The lock goes with the last process of the run.
            let lock = File::open(state.0.join(&state.names("run-")[0])).unwrap();
            until("the end of the agent", || lock.try_lock().is_ok()).await;
        }
        let waker = Waker::start(server, config(&text), &state);
        if !ends_first {
            waker.says("a run from before is not over").await;
            assert!(!folder.join("end.json").exists());
            work.write("go", "");
        }
        waker.says("nobody saw how it ended").await;
        assert_eq!(end_of(&folder), end("lost", true));
        let names = names_in(&folder);
        assert_eq!(names, ["about.json", "end.json", "stream.jsonl"]);
        assert!(!streams.0.join(&older).join("end.json").exists());
        waker.quit().await.unwrap();
    }
}

/// A waker that dies after it wrote the end and before it wrote the state.
#[tokio::test]
async fn an_end_that_is_there_is_not_written_again_as_lost() {
    let (server, mut client) = board().await;
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    let text = keeping(&streams.0, &streamed("pc/alice", &work, WAITS));
    let program = Program::start(server, &text, &state);
    task(&mut client, "t1", "pc/alice").await;
    let folder = going(&streams, "alice").await;
    until("the group on disk", || {
        state.read("state").contains("group")
    })
    .await;
    program.kill();
    let written = r#"{"format":1,"outcome":"completed","cut":false}"#;
    fs::write(folder.join("end.json"), written).unwrap();
    let waker = Waker::start(server, config(&text), &state);
    work.write("go", "");
    waker.says("nobody saw how it ended").await;
    assert_eq!(end_of(&folder), end("completed", false));
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn what_is_left_of_a_half_written_end_is_removed_with_its_folder() {
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    for start in 1..=100 {
        plant(&streams, &old("old", start), 0);
    }
    streams.write(&format!("{}/end.json.new", old("old", 1)), "{");
    one_run(&streams, &work, &state, "echo out").await;
    assert!(!streams.0.join(old("old", 1)).exists());
    assert_eq!(streams.names("pc_alice-").len(), 1);
}

#[tokio::test]
async fn a_folder_that_could_not_be_removed_still_counts() {
    for (more, kept) in [(0, 1), (1, 0)] {
        let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
        plant(&streams, &old("old", 1), 7 * MOST_STREAM + more);
        let stuck = streams.0.join(old("old", 1));
        fs::set_permissions(&stuck, PermissionsExt::from_mode(0o500)).unwrap();
        one_run(&streams, &work, &state, "echo out").await;
        fs::set_permissions(&stuck, PermissionsExt::from_mode(0o700)).unwrap();
        assert!(stuck.join("stream.jsonl").exists());
        assert_eq!(streams.names("pc_alice-").len(), kept, "{more}");
    }
}

/// Only a file system such as tmpfs takes files this long.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn sizes_too_large_to_add_up_are_still_too_large() {
    for (stuck, kept) in [(false, 1), (true, 0)] {
        let name = format!(
            "/dev/shm/harbormaster-waker-run-{}-{stuck}",
            std::process::id()
        );
        fs::create_dir(&name).unwrap();
        let (streams, work, state) = (Folder(name.into()), Folder::new(), Folder::new());
        let huge = i64::MAX.unsigned_abs();
        for start in 1..=1 + u64::from(stuck) {
            plant(&streams, &old("old", start), huge);
            for name in ["end.json", "end.json.new"] {
                let file = File::create(streams.0.join(old("old", start)).join(name));
                file.unwrap().set_len(huge).unwrap();
            }
        }
        // The newer one stays, so there is no room once the older one is gone.
        let newer = streams.0.join(old("old", 2));
        if stuck {
            fs::set_permissions(&newer, PermissionsExt::from_mode(0o500)).unwrap();
        }
        one_run(&streams, &work, &state, "echo out").await;
        if stuck {
            fs::set_permissions(&newer, PermissionsExt::from_mode(0o700)).unwrap();
        }
        assert!(!streams.0.join(old("old", 1)).exists());
        assert_eq!(streams.names("pc_alice-").len(), kept, "{stuck}");
    }
}

#[tokio::test]
async fn an_end_is_not_written_through_a_run_folder_that_became_a_link() {
    let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
    let other = Folder::new();
    other.write("end.json", "theirs");
    other.write("end.json.new", "theirs too");
    let script = format!(
        "d=$(echo {}/pc_alice-*); rm -r $d; ln -s {} $d",
        streams.0.display(),
        other.0.display()
    );
    let said = one_run(&streams, &work, &state, &script).await;
    assert!(!said.contains("not written"), "{said}");
    let folder = run_folder(&streams, "pc_alice-");
    assert!(fs::symlink_metadata(folder).unwrap().is_symlink());
    assert_eq!(other.read("end.json"), "theirs");
    assert_eq!(other.read("end.json.new"), "theirs too");
}

#[tokio::test]
async fn a_lost_run_gets_its_end_whatever_the_config_now_says_of_its_session() {
    for gone in [false, true] {
        let (server, mut client) = board().await;
        let (streams, work, state) = (Folder::new(), Folder::new(), Folder::new());
        let text = keeping(&streams.0, &streamed("pc/alice", &work, WAITS));
        let program = Program::start(server, &text, &state);
        task(&mut client, "t1", "pc/alice").await;
        let folder = going(&streams, "alice").await;
        until("the group on disk", || {
            state.read("state").contains("group")
        })
        .await;
        program.kill();
        let name = if gone { "pc/bob" } else { "pc/alice" };
        let session = shell(name, &work, WAITS) + "starts-per-task = 1\n";
        let waker = Waker::start(server, config(&keeping(&streams.0, &session)), &state);
        work.write("go", "");
        waker.says("nobody saw how it ended").await;
        assert_eq!(end_of(&folder), end("lost", true), "{gone}");
        waker.quit().await.unwrap();
    }
}
