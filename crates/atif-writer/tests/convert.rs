use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use harbormaster_atif::{Entry, Event, Reader};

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
