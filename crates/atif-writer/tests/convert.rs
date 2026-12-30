use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use harbormaster_atif::{Entry, Event, Reader};
use harbormaster_atif_writer::{Run, Translator};

fn run(args: &[&str]) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_harbormaster-atif-writer"))
        .args(args)
        .output()
        .unwrap();
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

fn convert(stream: &Path, log: &Path) -> (i32, String) {
    run(&[
        "convert",
        "claude",
        stream.to_str().unwrap(),
        log.to_str().unwrap(),
    ])
}

/// A path that nothing is at yet.
fn fresh(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_file(&path);
    path
}

fn sample() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/run.jsonl")
}

fn events(log: &Path) -> Vec<(String, Event)> {
    let mut reader = Reader::new(fs::File::open(log).unwrap());
    let mut events = Vec::new();
    while let Some(entry) = reader.next_entry().unwrap() {
        match entry {
            Entry::Event {
                trajectory_id,
                event,
            } => events.push((trajectory_id.unwrap(), *event)),
            other => panic!("{other:?}"),
        }
    }
    events
}

fn converted(name: &str, stream: &[u8]) -> Vec<(String, Event)> {
    let from = fresh(&format!("{name}.jsonl"));
    fs::write(&from, stream).unwrap();
    let log = fresh(&format!("{name}.atif-e.jsonl"));
    assert_eq!(convert(&from, &log), (0, String::new()));
    events(&log)
}

fn count(event: &Event, name: &str) -> u64 {
    let patch = event.trajectory.as_ref().unwrap();
    patch.extensions["dev.oakprow.harbormaster"][name]
        .as_u64()
        .unwrap()
}

#[test]
fn a_saved_stream_becomes_a_log() {
    let log = fresh("saved.atif-e.jsonl");
    assert_eq!(convert(&sample(), &log), (0, String::new()));
    let text = fs::read_to_string(&log).unwrap();
    assert!(!text.contains("hidden-"), "{text}");
    let events = events(&log);
    assert!(events.iter().all(|(trajectory, _)| trajectory == "run"));
    let times: Vec<&str> = events
        .iter()
        .map(|(_, event)| event.timestamp.as_deref().unwrap())
        .collect();
    // Lines before the first time of the stream's own take that time.
    assert_eq!(times[0], "2026-02-03T10:00:01.000Z");
    assert!(times.is_sorted(), "{times:?}");
    assert_eq!(events[0].1.event_id.as_deref(), Some("begin"));
    assert_eq!(events.last().unwrap().1.event_id.as_deref(), Some("end"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&log).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

#[test]
fn a_subagents_events_are_written_under_its_own_trajectory() {
    let stream = concat!(
        r#"{"type":"assistant","parent_tool_use_id":"call-1","message":{"id":"msg-1","content":[{"type":"text","text":"Looking."}]}}"#,
        "\n",
    );
    let events = converted("subagent", stream.as_bytes());
    let mut translator = Translator::new(Run {
        id: "subagent".to_owned(),
        session: String::new(),
        task: None,
    });
    let fallback = events[0].1.timestamp.clone().unwrap();
    let mut expected = translator.line(stream.trim_end().as_bytes(), 0, &fallback);
    expected.extend(translator.finish(None, false, &fallback));
    assert!(
        expected
            .iter()
            .any(|(trajectory, _)| trajectory != "subagent")
    );
    let ids = |events: &[(String, Event)]| {
        events
            .iter()
            .map(|(trajectory, event)| (trajectory.clone(), event.event_id.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&events), ids(&expected));
}

#[test]
fn the_same_stream_gives_the_same_ids() {
    let ids = |name: &str| {
        let log = fresh(name);
        assert_eq!(convert(&sample(), &log).0, 0);
        events(&log)
            .into_iter()
            .map(|(trajectory, event)| (trajectory, event.event_id))
            .collect::<Vec<_>>()
    };
    assert_eq!(ids("once.atif-e.jsonl"), ids("twice.atif-e.jsonl"));
}

#[test]
fn an_existing_log_is_not_touched() {
    let log = fresh("existing.atif-e.jsonl");
    fs::write(&log, "kept").unwrap();
    let (code, error) = convert(&sample(), &log);
    assert_eq!(code, 2, "{error}");
    assert_eq!(fs::read_to_string(&log).unwrap(), "kept");
}

#[test]
fn a_stream_that_is_not_a_plain_file_makes_no_log() {
    for stream in [
        fresh("missing.jsonl"),
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")),
    ] {
        let log = fresh("none.atif-e.jsonl");
        let (code, error) = convert(&stream, &log);
        assert_eq!(code, 2, "{error}");
        assert!(!log.exists());
    }
    assert_eq!(run(&["convert", "other", "a", "b"]).0, 2);
}

#[test]
fn only_a_claude_stream_is_converted() {
    let log = fresh("other-kind.atif-e.jsonl");
    let (code, error) = run(&[
        "convert",
        "other",
        sample().to_str().unwrap(),
        log.to_str().unwrap(),
    ]);
    assert_eq!(code, 2, "{error}");
    assert!(
        error.starts_with("usage: harbormaster-atif-writer "),
        "{error}"
    );
    assert!(!log.exists());
}

#[test]
fn the_error_names_the_path_it_is_about() {
    let log = fresh("named.atif-e.jsonl");
    let missing = fresh("named-missing.jsonl");
    let (_, stream_error) = convert(&missing, &log);
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let (_, folder_error) = convert(folder, &log);
    fs::write(&log, "kept").unwrap();
    let (_, log_error) = convert(&sample(), &log);
    let errors = [
        (stream_error, "STREAM"),
        (folder_error, "STREAM"),
        (log_error, "LOG"),
    ];
    for (error, name) in errors {
        let start = format!("cannot convert: {name}: ");
        assert!(error.starts_with(&start), "{error}");
        assert_eq!(error.lines().count(), 1, "{error}");
        assert!(!error.contains(env!("CARGO_TARGET_TMPDIR")), "{error}");
    }
}

#[test]
fn a_last_line_without_its_end_is_read_if_it_is_whole() {
    let whole = converted("whole", br#"{"type":"result","is_error":false}"#);
    let end = &whole.last().unwrap().1;
    assert_eq!(
        end.trajectory.as_ref().unwrap().status.as_deref(),
        Some("completed")
    );
    assert_eq!(count(end, "cut"), 0);

    let part = converted("part", br#"{"type":"result","is_err"#);
    let end = &part.last().unwrap().1;
    assert_eq!(
        end.trajectory.as_ref().unwrap().status.as_deref(),
        Some("lost")
    );
    assert_eq!((count(end, "cut"), count(end, "unreadable")), (1, 0));
}

#[test]
fn a_line_over_the_limit_is_unreadable_and_the_rest_is_read() {
    let line = |length: usize| {
        let start = r#"{"type":"odd","text":""#;
        let fill = "a".repeat(length - start.len() - 2);
        format!("{start}{fill}\"}}\n")
    };
    let stream = [
        line(8 << 20),
        line((8 << 20) + 1),
        "{\"type\":\"odd\"}\n".to_owned(),
    ]
    .concat();
    let events = converted("long", stream.as_bytes());
    let end = &events.last().unwrap().1;
    assert_eq!((count(end, "unreadable"), count(end, "unknown")), (1, 2));
}

#[test]
fn a_last_line_that_is_blank_or_too_full_is_not_cut() {
    let blank = converted("blank", b"{\"type\":\"result\",\"is_error\":false}\n  \t");
    let end = &blank.last().unwrap().1;
    assert_eq!((count(end, "cut"), count(end, "unreadable")), (0, 0));

    let full = format!("{{\"type\":\"odd\",\"a\":[{}1]}}", "1,".repeat(500_000));
    let events = converted("full", full.as_bytes());
    let end = &events.last().unwrap().1;
    assert_eq!((count(end, "cut"), count(end, "unreadable")), (0, 1));

    // Without its end it lacks a part, and is still too full to be parsed.
    let part = full.strip_suffix("]}").unwrap();
    let events = converted("full-part", part.as_bytes());
    let end = &events.last().unwrap().1;
    assert_eq!((count(end, "cut"), count(end, "unreadable")), (0, 1));
}

#[test]
fn only_a_last_line_without_its_end_is_cut() {
    for (stream, counts) in [
        ("{bad\n{\"type\":\"res", (1, 1)),
        ("{bad\n", (0, 1)),
        ("{bad\r\n", (0, 1)),
    ] {
        let events = converted("broken", stream.as_bytes());
        let end = &events.last().unwrap().1;
        assert_eq!(
            (count(end, "cut"), count(end, "unreadable")),
            counts,
            "{stream:?}"
        );
    }
}

#[test]
fn a_stream_without_times_takes_the_date_of_the_file() {
    let from = fresh("dated.jsonl");
    fs::write(&from, "{\"type\":\"result\",\"is_error\":false}\n").unwrap();
    let date = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    fs::File::options()
        .write(true)
        .open(&from)
        .unwrap()
        .set_modified(date)
        .unwrap();
    let log = fresh("dated.atif-e.jsonl");
    assert_eq!(convert(&from, &log), (0, String::new()));
    for (_, event) in events(&log) {
        assert_eq!(event.timestamp.as_deref(), Some("2023-11-14T22:13:20.000Z"));
    }
}

/// A file size limit of nothing makes every write fail, as a full disk does.
#[cfg(unix)]
#[test]
fn a_log_that_cannot_be_written_whole_is_removed() {
    let log = fresh("full-disk.atif-e.jsonl");
    let output = Command::new("sh")
        .args(["-c", "trap '' XFSZ; ulimit -f 0; exec \"$0\" \"$@\""])
        .arg(env!("CARGO_BIN_EXE_harbormaster-atif-writer"))
        .args(["convert", "claude"])
        .args([&sample(), &log])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!log.exists());
}

/// Opening a pipe that nobody writes to waits for ever.
#[cfg(unix)]
#[test]
fn a_named_pipe_as_the_stream_is_refused_at_once() {
    use std::process::Stdio;
    use std::thread;
    use std::time::Instant;

    let pipe = fresh("pipe.jsonl");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let log = fresh("pipe.atif-e.jsonl");
    let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster-atif-writer"))
        .args(["convert", "claude"])
        .args([&pipe, &log])
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(20) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the pipe was opened");
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(2));
    assert!(!log.exists());
}

#[test]
fn a_stream_with_a_subagent_gives_one_log_with_both_trajectories() {
    let lines = [
        r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"call-1","name":"Agent","input":{"prompt":"hidden-prompt"}}]}}"#,
        r#"{"type":"assistant","parent_tool_use_id":"call-1","agent_id":"agent-1","message":{"content":[{"type":"tool_use","id":"call-2","name":"Bash","input":{"command":"ls"}}]}}"#,
        r#"{"type":"user","parent_tool_use_id":"call-1","agent_id":"agent-1","message":{"content":[{"type":"tool_result","tool_use_id":"call-2","content":"a.txt"}]}}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call-1","content":"hidden-answer"}]}}"#,
        r#"{"type":"result","is_error":false}"#,
    ];
    let events = converted("both", (lines.join("\n") + "\n").as_bytes());
    let actions = |of: &str| {
        events
            .iter()
            .filter(|(trajectory, _)| trajectory == of)
            .filter_map(|(_, event)| event.action.as_ref()?.action_id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(actions("both"), ["call-1", "call-1"]);
    assert_eq!(actions("both/agent-1"), ["call-2", "call-2"]);
    assert!(
        events
            .iter()
            .all(|(trajectory, _)| ["both", "both/agent-1"].contains(&trajectory.as_str()))
    );
    let patch = |of: &str, pick: fn(&harbormaster_atif::Trajectory) -> Option<String>| {
        events
            .iter()
            .filter(|(trajectory, _)| trajectory == of)
            .find_map(|(_, event)| pick(event.trajectory.as_ref()?))
    };
    assert_eq!(
        patch("both/agent-1", |patch| patch.parent_trajectory_id.clone()).as_deref(),
        Some("both")
    );
    for of in ["both", "both/agent-1"] {
        let status = patch(of, |patch| patch.status.clone());
        assert_eq!(status.as_deref(), Some("completed"), "{of}");
    }
    let log = fs::read_to_string(Path::new(env!("CARGO_TARGET_TMPDIR")).join("both.atif-e.jsonl"));
    assert!(!log.unwrap().contains("hidden-"));
}

#[test]
fn an_unfinished_last_line_that_is_json_but_no_object_is_unreadable() {
    let events = converted("list", b"[1]");
    let end = &events.last().unwrap().1;
    assert_eq!((count(end, "cut"), count(end, "unreadable")), (0, 1));
}
