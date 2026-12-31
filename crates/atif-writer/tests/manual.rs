//! What `docs/ATIF.md` warns of is what the writer does.

#![cfg(unix)]

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use harbormaster_atif::{About, End, Event, Outcome, Writer};
use serde_json::json;

/// The manual without its line breaks and bold marks.
fn manual() -> String {
    let page = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/ATIF.md");
    let page = fs::read_to_string(page).unwrap().replace("**", "");
    page.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn some_masks_have_no_mark() {
    let init = json!({"type": "system", "subtype": "init",
        "cwd": "/w/password=hunter2hunter2/x"});
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("manual-marks");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let (stream, log) = (root.join("run.jsonl"), root.join("run.atif-e.jsonl"));
    fs::write(&stream, format!("{init}\n")).unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_harbormaster-atif-writer"))
        .args(["convert", "claude"])
        .args([&stream, &log])
        .status()
        .unwrap();
    assert!(status.success());
    let log = fs::read_to_string(log).unwrap();

    assert!(log.contains("[REDACTED]"), "{log}");
    assert!(!log.contains("modified_fields"), "{log}");
    assert!(manual().contains("no mark does not mean that nothing is missing"));
}

struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn private(folder: PathBuf) -> PathBuf {
    fs::create_dir_all(&folder).unwrap();
    fs::set_permissions(&folder, Permissions::from_mode(0o700)).unwrap();
    folder
}

#[test]
fn a_second_writer_on_the_same_streams_is_not_refused() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("manual-two-writers");
    let _ = fs::remove_dir_all(&root);
    let streams = private(root.join("streams"));
    let mut writers = ["logs", "other-logs"].map(|name| {
        let logs = private(root.join(name));
        let child = Command::new(env!("CARGO_BIN_EXE_harbormaster-atif-writer"))
            .arg("follow")
            .args([&streams, &logs])
            .spawn()
            .unwrap();
        (Program(child), logs.join("follow.lock"))
    });

    let started = Instant::now();
    while !writers.iter().all(|(_, lock)| lock.exists()) {
        assert!(started.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(20));
    }
    // A refused one would be gone by now.
    std::thread::sleep(Duration::from_millis(500));
    for (writer, _) in &mut writers {
        assert!(writer.0.try_wait().unwrap().is_none());
    }
    assert!(manual().contains("nothing stops a second writer on the same streams folder"));
}

/// The shell block of the manual that removes the raw output of ended runs.
fn raw_output_loop() -> String {
    let page =
        fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/ATIF.md")).unwrap();
    let mut lines = page.lines();
    while let Some(line) = lines.next() {
        if line.trim() != "```sh" {
            continue;
        }
        let mut block = Vec::new();
        for line in lines.by_ref() {
            if line.trim() == "```" {
                break;
            }
            block.push(line);
        }
        let script = block.join("\n");
        if script.contains("for run in *") && script.contains("rm -r --") {
            return script;
        }
    }
    panic!("the manual has no loop that removes raw output");
}

fn run_raw_output_loop(home: &Path) {
    let script = raw_output_loop();
    let output = Command::new("sh")
        .arg("-c")
        .arg(script)
        .env("HOME", home)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn raw_run(streams: &Path, run: &str) -> PathBuf {
    let folder = streams.join(run);
    fs::create_dir(&folder).unwrap();
    fs::set_permissions(&folder, Permissions::from_mode(0o700)).unwrap();
    fs::write(folder.join("stream.jsonl"), "{\"type\":\"system\"}\n").unwrap();
    fs::write(folder.join("about.json"), "{}").unwrap();
    fs::write(folder.join("end.json"), "{}").unwrap();
    folder
}

fn write_log(logs: &Path, run: &str, events: &[(&str, &str)]) {
    let folder = logs.join(run);
    fs::create_dir(&folder).unwrap();
    fs::set_permissions(&folder, Permissions::from_mode(0o700)).unwrap();
    let mut bytes = Vec::new();
    let mut writer = Writer::new(&mut bytes, "2026-12-31T00:00:00.000Z").unwrap();
    for (trajectory, id) in events {
        let event = Event {
            event_id: Some((*id).to_owned()),
            timestamp: Some("2026-12-31T00:00:00.000Z".to_owned()),
            ..Event::default()
        };
        writer.event(trajectory, &event).unwrap();
    }
    fs::write(folder.join("log.atif-e.jsonl"), bytes).unwrap();
}

#[test]
fn the_raw_output_loop_removes_only_ended_runs() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("manual-raw-loop");
    let _ = fs::remove_dir_all(&root);
    let home = private(root.join("home"));
    let streams = private(home.join(".local/state/harbormaster-streams"));
    let logs = private(home.join(".local/state/harbormaster-logs"));

    // The run whose log's last line is its own end event goes.
    let ended = raw_run(&streams, "ended");
    write_log(&logs, "ended", &[("ended", "begin"), ("ended", "end")]);
    fs::write(logs.join("ended/flags.jsonl"), "{\"done\":true}\n").unwrap();
    let one_line = raw_run(&streams, "one-line");
    write_log(&logs, "one-line", &[("one-line", "end")]);

    // Everything else stays.
    let going = raw_run(&streams, "going");
    write_log(&logs, "going", &[("going", "begin")]);
    let cut = raw_run(&streams, "cut");
    write_log(&logs, "cut", &[("cut", "begin"), ("cut", "cut")]);
    let subagent = raw_run(&streams, "subagent");
    write_log(
        &logs,
        "subagent",
        &[("subagent", "begin"), ("subagent/helper", "end")],
    );
    let followed = raw_run(&streams, "followed");
    write_log(
        &logs,
        "followed",
        &[
            ("followed", "begin"),
            ("followed", "end"),
            ("followed", "later"),
        ],
    );
    let other = raw_run(&streams, "other");
    write_log(&logs, "other", &[("another", "begin"), ("another", "end")]);
    let similar = raw_run(&streams, "similar");
    write_log(&logs, "similar", &[("similar-more", "end")]);
    let no_log = raw_run(&streams, "no-log");
    let empty = raw_run(&streams, "empty-log");
    write_log(&logs, "empty-log", &[]);
    fs::write(logs.join("empty-log/log.atif-e.jsonl"), "").unwrap();
    let junk = raw_run(&streams, "junk");
    write_log(&logs, "junk", &[]);
    fs::write(logs.join("junk/log.atif-e.jsonl"), "end\n").unwrap();
    let unfinished = raw_run(&streams, "unfinished");
    write_log(&logs, "unfinished", &[("unfinished", "end")]);
    let unfinished_log = logs.join("unfinished/log.atif-e.jsonl");
    let mut bytes = fs::read(&unfinished_log).unwrap();
    bytes.extend_from_slice(b"{\"type\":");
    fs::write(&unfinished_log, bytes).unwrap();

    let notes = streams.join("notes");
    fs::write(&notes, "kept").unwrap();
    let unrelated = streams.join("unrelated");
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join("kept"), "kept").unwrap();
    let other_log = logs.join("not-a-run/log.atif-e.jsonl");
    fs::create_dir_all(other_log.parent().unwrap()).unwrap();
    fs::write(&other_log, "kept").unwrap();

    run_raw_output_loop(&home);

    for gone in [&ended, &one_line] {
        assert!(!gone.exists(), "{gone:?}");
    }
    for kept in [
        &going,
        &cut,
        &subagent,
        &followed,
        &other,
        &similar,
        &no_log,
        &empty,
        &junk,
        &unfinished,
        &notes,
        &unrelated,
    ] {
        assert!(kept.exists(), "{kept:?}");
    }
    for kept in [
        logs.join("ended/log.atif-e.jsonl"),
        logs.join("ended/flags.jsonl"),
        logs.join("one-line/log.atif-e.jsonl"),
        logs.join("going/log.atif-e.jsonl"),
        other_log,
    ] {
        assert!(kept.exists(), "{kept:?}");
    }
    assert!(manual().contains("It removes a run only if the last line of its log ends the run."));
}

#[test]
fn the_raw_output_loop_works_while_the_writer_runs() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("manual-raw-live");
    let _ = fs::remove_dir_all(&root);
    let home = private(root.join("home"));
    let streams = private(home.join(".local/state/harbormaster-streams"));
    let logs = private(home.join(".local/state/harbormaster-logs"));
    let line = concat!(
        r#"{"type":"assistant","message":{"id":"a","content":[{"type":"text","text":"Testing."}]}}"#,
        "\n",
    );

    let ended = "pc_alice-0123456789abcdef0123456789abcdef-1767220000";
    let going = "pc_alice-fedcba9876543210fedcba9876543210-1767220001";
    for (run, over) in [(ended, true), (going, false)] {
        let raw = raw_run(&streams, run);
        fs::write(raw.join("stream.jsonl"), line).unwrap();
        let about = About {
            run_id: run.to_owned(),
            session: "pc/alice".to_owned(),
            stream: "claude".to_owned(),
            work_folder: "/work".into(),
            started: 1,
            latest_end: 4_000_000_000,
            task: None,
            note: None,
        };
        fs::write(raw.join("about.json"), about.to_json().unwrap()).unwrap();
        if over {
            let end = End {
                outcome: Outcome::Completed,
                cut: false,
            };
            fs::write(raw.join("end.json"), end.to_json().unwrap()).unwrap();
        } else {
            fs::remove_file(raw.join("end.json")).unwrap();
        }
    }

    let mut writer = Program(
        Command::new(env!("CARGO_BIN_EXE_harbormaster-atif-writer"))
            .arg("follow")
            .args([&streams, &logs])
            .spawn()
            .unwrap(),
    );
    let ended_log = logs.join(ended).join("log.atif-e.jsonl");
    let going_log = logs.join(going).join("log.atif-e.jsonl");
    let started = Instant::now();
    while !(fs::read_to_string(&ended_log)
        .is_ok_and(|log| log.ends_with('\n') && log.contains(r#""event_id":"end""#))
        && fs::read_to_string(&going_log)
            .is_ok_and(|log| log.ends_with('\n') && log.contains(r#""event_id":"begin""#)))
    {
        assert!(started.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(20));
    }

    run_raw_output_loop(&home);

    assert!(!streams.join(ended).exists());
    assert!(streams.join(going).exists());
    assert!(ended_log.exists());
    assert!(going_log.exists());
    std::thread::sleep(Duration::from_millis(200));
    assert!(writer.0.try_wait().unwrap().is_none());
    drop(writer);
}
