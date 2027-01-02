#![cfg(unix)]

use std::fs::{self, OpenOptions, Permissions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use harbormaster_analyzer::Follow;
use serde_json::{Value, json};

const META: &str = concat!(
    r#"{"type":"meta","meta":{"schema_version":"ATIF-v2.0","document_type":"events"}}"#,
    "\n",
);
const ANALYZER: &str = env!("CARGO_BIN_EXE_harbormaster-analyzer");

fn mode(path: &Path, bits: u32) {
    fs::set_permissions(path, Permissions::from_mode(bits)).unwrap();
}

/// A fresh, private `LOGS`.
fn logs(name: &str) -> PathBuf {
    let logs = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("follow-{name}"));
    let _ = fs::remove_dir_all(&logs);
    fs::create_dir_all(&logs).unwrap();
    mode(&logs, 0o700);
    logs
}

fn event(trajectory: &str, id: &str, mut payload: Value) -> String {
    payload["event_id"] = json!(id);
    let record = json!({"type": "event", "trajectory_id": trajectory, "event": payload});
    format!("{record}\n")
}

fn failure(run: &str, number: usize) -> String {
    let action = json!({"action_id": format!("c{number}"), "name": "shell", "errored": true,
        "canonical": {"shell_command": {"command": "cargo test"}}});
    event(run, &format!("b{number}"), json!({ "action": action }))
}

fn failures(run: &str, numbers: std::ops::Range<usize>) -> String {
    numbers.map(|number| failure(run, number)).collect()
}

fn end(trajectory: &str) -> String {
    let patch = json!({"trajectory": {"status": "completed"}});
    event(trajectory, "end", patch)
}

fn put(logs: &Path, run: &str, text: &str) {
    let folder = logs.join(run);
    if !folder.exists() {
        fs::create_dir(&folder).unwrap();
        mode(&folder, 0o700);
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("log.atif-e.jsonl"))
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

fn flags_path(logs: &Path, run: &str) -> PathBuf {
    logs.join(run).join("flags.jsonl")
}

/// The records of `flags.jsonl`, each as `flag`, `done` or `format`.
fn written(logs: &Path, run: &str) -> Vec<String> {
    let text = fs::read_to_string(flags_path(logs, run)).unwrap_or_default();
    assert!(text.is_empty() || text.ends_with('\n'), "{text:?}");
    text.lines()
        .map(|line| {
            let record: Value = serde_json::from_str(line).unwrap();
            match record["flag"].as_str() {
                Some(flag) => flag.to_owned(),
                None if record["done"] == true => "done".to_owned(),
                None => format!("format {}", record["format"]),
            }
        })
        .collect()
}

/// Opens `LOGS` once its lock is free. A program that another test is starting
/// holds a copy of a lock for a moment.
fn open(logs: &Path) -> Follow {
    let since = Instant::now();
    loop {
        match Follow::open(logs) {
            Err(error)
                if error.kind() == ErrorKind::WouldBlock
                    && since.elapsed() < Duration::from_secs(5) =>
            {
                thread::sleep(Duration::from_millis(50));
            }
            opened => return opened.unwrap(),
        }
    }
}

struct Looked {
    flags: Vec<String>,
    messages: Vec<String>,
}

fn take(follow: &mut Follow) -> Looked {
    let mut flags = Vec::new();
    let messages = follow.look(|flag| flags.push(flag.to_owned()));
    Looked { flags, messages }
}

/// The kinds and runs that one look prints.
fn look(follow: &mut Follow) -> Vec<String> {
    take(follow)
        .flags
        .iter()
        .map(|line| {
            let flag: Value = serde_json::from_str(line).unwrap();
            format!(
                "{} {}",
                flag["run"].as_str().unwrap(),
                flag["flag"].as_str().unwrap()
            )
        })
        .collect()
}

#[test]
fn a_flag_is_printed_and_added_to_a_private_file() {
    let logs = logs("one");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..3)));
    let mut follow = open(&logs);
    assert!(take(&mut follow).flags.is_empty());
    assert!(!flags_path(&logs, "a").exists());

    put(&logs, "a", &failure("a", 3));
    let looked = take(&mut follow);

    assert_eq!(
        looked.flags,
        [r#"{"flag":"repeat-failure","run":"a","event_id":"b3","count":4}"#]
    );
    assert_eq!(written(&logs, "a"), ["format 1", "repeat-failure"]);
    let text = fs::read_to_string(flags_path(&logs, "a")).unwrap();
    assert!(text.contains(r#""command":"cargo test""#), "{text}");
    let bits = fs::metadata(flags_path(&logs, "a")).unwrap().permissions();
    assert_eq!(bits.mode() & 0o777, 0o600);
    assert!(take(&mut follow).flags.is_empty());
}

#[test]
fn a_stop_after_any_piece_leaves_each_flag_once() {
    let logs = logs("stops");
    let text = format!("{META}{}{}", failures("a", 0..12), end("a"));
    let mut printed = Vec::new();
    for piece in text.as_bytes().chunks(97) {
        put(&logs, "a", std::str::from_utf8(piece).unwrap());
        printed.extend(look(&mut open(&logs)));
    }
    printed.extend(look(&mut open(&logs)));

    assert_eq!(printed, ["a repeat-failure", "a fix-loop"]);
    let records = ["format 1", "repeat-failure", "fix-loop", "done"];
    assert_eq!(written(&logs, "a"), records);
}

#[test]
fn an_unfinished_line_of_the_flags_is_cut_off_and_what_is_there_stays() {
    let logs = logs("unfinished");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..10)));
    let there = "{\"format\":1}\n{\"flag\":\"repeat-failure\"}\n{\"flag\":\"fix-";
    fs::write(flags_path(&logs, "a"), there).unwrap();

    assert_eq!(look(&mut open(&logs)), ["a fix-loop"]);

    let records = ["format 1", "repeat-failure", "fix-loop"];
    assert_eq!(written(&logs, "a"), records);
}

#[test]
fn a_finished_run_is_marked_and_not_opened_again() {
    let logs = logs("done");
    let patch = end("a/sub");
    put(&logs, "a", &format!("{META}{patch}"));
    let mut follow = open(&logs);
    take(&mut follow);
    assert!(written(&logs, "a").is_empty(), "a subagent's end ended it");

    put(&logs, "a", &end("a"));
    take(&mut follow);
    assert_eq!(written(&logs, "a"), ["format 1", "done"]);

    let log = logs.join("a/log.atif-e.jsonl");
    fs::write(&log, format!("{META}{}", failures("a", 0..4))).unwrap();
    assert!(look(&mut follow).is_empty());
    drop(follow);
    assert!(look(&mut open(&logs)).is_empty());
    mode(&log, 0o000);
    assert!(take(&mut open(&logs)).messages.is_empty());
}

#[test]
fn a_log_that_has_gained_nothing_is_not_opened_again() {
    let logs = logs("quiet");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..3)));
    let mut follow = open(&logs);
    take(&mut follow);
    mode(&logs.join("a/log.atif-e.jsonl"), 0o000);

    let messages = take(&mut follow).messages;

    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn a_hundred_logs_are_followed_at_once() {
    let logs = logs("hundred");
    for run in 0..100 {
        let run = format!("r{run:03}");
        put(&logs, &run, &format!("{META}{}", failures(&run, 0..4)));
    }

    let printed = look(&mut open(&logs));

    assert_eq!(printed.len(), 100);
    assert_eq!(written(&logs, "r099"), ["format 1", "repeat-failure"]);
}

#[test]
fn a_pipe_a_link_and_a_damaged_log_hold_up_nothing() {
    let logs = logs("odd");
    let target = logs.join("target");
    fs::write(&target, format!("{META}{}", failures("link", 0..4))).unwrap();
    for run in ["pipe", "link", "damaged", "other"] {
        fs::create_dir(logs.join(run)).unwrap();
        mode(&logs.join(run), 0o700);
    }
    let pipe = logs.join("pipe/log.atif-e.jsonl");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    symlink(&target, logs.join("link/log.atif-e.jsonl")).unwrap();
    put(&logs, "damaged", "not a log, /etc/secret\n");
    put(&logs, "zz", &format!("{META}{}", failures("zz", 0..4)));
    let mut follow = open(&logs);

    let first = take(&mut follow);
    let second = take(&mut follow);

    assert_eq!(first.flags.len(), 1, "{:?}", first.flags);
    assert_eq!(first.messages.len(), 3, "{:?}", first.messages);
    assert!(!first.messages.concat().contains("secret"));
    assert!(second.flags.is_empty() && second.messages.is_empty());
}

#[test]
fn a_log_cut_back_is_read_again_from_its_start() {
    let logs = logs("shorter");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..5)));
    let mut follow = open(&logs);
    assert_eq!(look(&mut follow), ["a repeat-failure"]);

    let log = logs.join("a/log.atif-e.jsonl");
    fs::write(&log, format!("{META}{}", failures("a", 0..3))).unwrap();
    assert!(look(&mut follow).is_empty());
    put(&logs, "a", &failures("a", 3..10));

    assert_eq!(look(&mut follow), ["a fix-loop"]);
    let records = ["format 1", "repeat-failure", "fix-loop"];
    assert_eq!(written(&logs, "a"), records);
}

#[test]
fn a_log_replaced_by_a_new_file_is_read_again_from_its_start() {
    let logs = logs("replaced");
    let old = format!("{META}{}{}", failures("a", 0..3), filler(2000));
    put(&logs, "a", &old);
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());

    // All four failures lie before where the old file was read to, and those
    // of the old file are not counted with them.
    let next = logs.join("a/next");
    let new = format!("{META}{}{}", failures("a", 3..7), filler(4000));
    fs::write(&next, new).unwrap();
    fs::rename(&next, logs.join("a/log.atif-e.jsonl")).unwrap();

    assert_eq!(
        take(&mut follow).flags,
        [r#"{"flag":"repeat-failure","run":"a","event_id":"b6","count":4}"#]
    );
}

#[test]
fn a_log_replaced_by_one_of_the_same_length_is_read_again_from_its_start() {
    let logs = logs("same-length");
    let old = format!("{META}{}{}", failures("a", 0..3), filler(2000));
    put(&logs, "a", &old);
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());

    let next = logs.join("a/next");
    let head = format!("{META}{}", failures("a", 3..7));
    // `filler` adds the line end to the length it is given.
    let new = format!("{head}{}", filler(old.len() - head.len() - 1));
    assert_eq!(new.len(), old.len());
    fs::write(&next, new).unwrap();
    fs::rename(&next, logs.join("a/log.atif-e.jsonl")).unwrap();

    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn a_log_that_was_gone_for_a_look_is_read_again_from_its_start() {
    let logs = logs("gone");
    let old = format!("{META}{}{}", failures("a", 0..3), filler(2000));
    put(&logs, "a", &old);
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());

    // The same inode comes back, as a new file can get the number of a
    // removed one.
    let (log, aside) = (logs.join("a/log.atif-e.jsonl"), logs.join("a/aside"));
    fs::rename(&log, &aside).unwrap();
    assert!(look(&mut follow).is_empty());
    let new = format!("{META}{}{}", failures("a", 3..7), filler(4000));
    fs::write(&aside, new).unwrap();
    fs::rename(&aside, &log).unwrap();

    assert_eq!(
        take(&mut follow).flags,
        [r#"{"flag":"repeat-failure","run":"a","event_id":"b6","count":4}"#]
    );
}

/// Waits until a new file gets a later creation time than `file` has, as the
/// clock of a file system moves in steps. False if it keeps no such time.
fn wait_past_creation_of(file: &Path) -> bool {
    let Ok(old) = fs::metadata(file).unwrap().created() else {
        return false;
    };
    let probe = file.with_extension("probe");
    loop {
        fs::write(&probe, "").unwrap();
        let new = fs::metadata(&probe).unwrap().created().unwrap();
        fs::remove_file(&probe).unwrap();
        if new > old {
            return true;
        }
    }
}

/// The new file often gets the inode number of the removed one.
#[test]
fn a_log_removed_and_made_again_between_two_looks_is_read_from_its_start() {
    let logs = logs("remade");
    put(&logs, "a", &format!("{META}{}", filler(2000)));
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());

    let log = logs.join("a/log.atif-e.jsonl");
    // Without creation times the two files can look the same.
    if !wait_past_creation_of(&log) {
        return;
    }
    fs::remove_file(&log).unwrap();
    let new = format!("{META}{}{}", failures("a", 0..4), filler(4000));
    put(&logs, "a", &new);

    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn a_log_cut_back_is_counted_from_nothing() {
    let logs = logs("recount");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..3)));
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());

    let log = logs.join("a/log.atif-e.jsonl");
    fs::write(&log, format!("{META}{}", failures("a", 3..5))).unwrap();

    assert!(look(&mut follow).is_empty());
}

/// A line of `bytes` bytes and its end, which says nothing of an action.
fn filler(bytes: usize) -> String {
    let line = r#"{"type":"other","pad":""}"#;
    format!(
        "{{\"type\":\"other\",\"pad\":\"{}\"}}\n",
        "y".repeat(bytes - line.len())
    )
}

#[test]
fn a_turn_reads_at_most_4_mib_of_a_log() {
    let logs = logs("turns");
    let large = format!("{META}{}{}", filler(1 << 20).repeat(9), failures("a", 0..4));
    put(&logs, "a", &large);
    put(&logs, "b", &format!("{META}{}", failures("b", 0..4)));
    let mut follow = open(&logs);

    assert_eq!(look(&mut follow), ["b repeat-failure"]);
    assert!(look(&mut follow).is_empty());
    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn a_line_longer_than_a_turn_is_read_once_it_has_ended() {
    let logs = logs("long");
    let action = json!({"action_id": "c3", "errored": true, "name": "shell",
        "arguments": {"pad": "y".repeat(6 << 20)},
        "canonical": {"shell_command": {"command": "cargo test"}}});
    let long = event("a", "b3", json!({ "action": action }));
    let (begun, rest) = long.split_at(5 << 20);
    put(&logs, "a", &format!("{META}{}{begun}", failures("a", 0..3)));
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());
    assert!(look(&mut follow).is_empty());

    put(&logs, "a", rest);

    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn a_line_over_the_limit_is_passed_over_and_counted() {
    let logs = logs("over");
    let over = filler((16 << 20) + 2);
    let (begun, rest) = over.split_at(over.len() - 10);
    put(&logs, "a", &format!("{META}{begun}"));
    let mut follow = open(&logs);
    let mut printed: Vec<String> = (0..6).flat_map(|_| look(&mut follow)).collect();
    put(&logs, "a", &format!("{rest}{}", failures("a", 0..4)));
    printed.extend((0..3).flat_map(|_| look(&mut follow)));

    assert_eq!(printed, ["a log-incomplete", "a repeat-failure"]);
}

#[test]
fn the_rest_of_a_long_line_is_taken_without_waiting_for_its_end() {
    let logs = logs("long-rest");
    let over = filler((16 << 20) + 100);
    let (head, rest) = over.split_at((16 << 20) + 1);
    let (middle, rest) = rest.split_at(5);
    let (second, tail) = rest.split_at(5);
    let log = logs.join("a/log.atif-e.jsonl");
    put(&logs, "a", &format!("{META}{head}"));
    let mut follow = open(&logs);
    // The meta record, then the first part of the long line.
    assert!(look(&mut follow).is_empty());
    assert!(look(&mut follow).is_empty());

    put(&logs, "a", middle);
    assert!(look(&mut follow).is_empty());
    put(&logs, "a", second);
    assert!(look(&mut follow).is_empty());

    // The rest of the long line was taken, so a new time does not open the log.
    let file = OpenOptions::new().write(true).open(&log).unwrap();
    file.set_modified(SystemTime::now() + Duration::from_secs(2))
        .unwrap();
    mode(&log, 0o000);
    let waited = take(&mut follow);
    assert!(waited.messages.is_empty(), "{:?}", waited.messages);

    mode(&log, 0o600);
    put(&logs, "a", tail);
    assert_eq!(look(&mut follow), ["a log-incomplete"]);
}

#[test]
fn a_line_of_the_limit_without_its_end_waits_for_it() {
    let logs = logs("limit-line");
    let line = filler(16 << 20);
    let line = line.strip_suffix('\n').unwrap();
    assert_eq!(line.len(), 16 << 20);
    put(&logs, "a", &format!("{META}{line}"));
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());
    assert!(look(&mut follow).is_empty());

    put(&logs, "a", &format!("\n{}", failures("a", 0..4)));
    assert!(look(&mut follow).is_empty());
    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn flags_that_cannot_be_written_are_printed_and_written_later() {
    let logs = logs("unwritable");
    put(
        &logs,
        "a",
        &format!("{META}{}{}", failures("a", 0..4), end("a")),
    );
    fs::create_dir(flags_path(&logs, "a")).unwrap();
    let mut follow = open(&logs);

    let first = take(&mut follow);
    let second = take(&mut follow);

    assert_eq!(first.flags.len(), 1);
    assert_eq!(first.messages.len(), 1, "{:?}", first.messages);
    assert!(second.flags.is_empty() && second.messages.is_empty());
    fs::remove_dir(flags_path(&logs, "a")).unwrap();
    assert!(take(&mut follow).flags.is_empty());
    let records = ["format 1", "repeat-failure", "done"];
    assert_eq!(written(&logs, "a"), records);
}

#[test]
fn flags_of_another_format_are_left_as_they_are() {
    let logs = logs("format");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..4)));
    fs::write(flags_path(&logs, "a"), "{\"format\":2}\n").unwrap();
    let mut follow = open(&logs);

    let first = take(&mut follow);

    assert!(first.flags.is_empty());
    assert_eq!(first.messages.len(), 1);
    let text = fs::read_to_string(flags_path(&logs, "a")).unwrap();
    assert_eq!(text, "{\"format\":2}\n");
}

#[test]
fn nothing_of_a_hostile_log_is_printed() {
    let logs = logs("hostile");
    let hostile = "rm -rf /home; say /etc/passwd \u{1b}]0;x\u{7}";
    let mut text = META.to_owned();
    for number in 0..10 {
        let action = json!({"action_id": format!("{hostile}{number}"), "name": hostile,
            "errored": true, "arguments": {"path": hostile},
            "canonical": {"shell_command": {"command": hostile}}});
        let patch = json!({"extensions": {"dev.oakprow.harbormaster": {"run_id": hostile}}});
        let payload = json!({"action": action, "trajectory": patch});
        text.push_str(&event(hostile, hostile, payload));
    }
    put(&logs, "a", &text);
    put(&logs, "bad name; rm", &text);

    let looked = take(&mut open(&logs));

    assert_eq!(
        looked.flags,
        [
            r#"{"flag":"repeat-failure","run":"a","count":4}"#,
            r#"{"flag":"fix-loop","run":"a","count":10}"#,
        ]
    );
    assert_eq!(looked.messages.len(), 1, "{:?}", looked.messages);
    assert!(!looked.messages[0].contains("rm"), "{:?}", looked.messages);
    assert!(!flags_path(&logs, "bad name; rm").exists());
}

#[test]
fn a_run_folder_that_is_removed_is_forgotten() {
    let logs = logs("removed");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..4)));
    let mut follow = open(&logs);
    take(&mut follow);

    fs::remove_dir_all(logs.join("a")).unwrap();
    let gone = take(&mut follow);
    put(&logs, "a", &format!("{META}{}", failures("a", 0..4)));

    assert!(gone.messages.is_empty(), "{:?}", gone.messages);
    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn logs_that_others_can_write_to_or_another_follower_holds_are_refused() {
    let logs = logs("refused");
    assert!(Follow::open(&logs.join("missing")).is_err());
    mode(&logs, 0o722);
    assert!(Follow::open(&logs).is_err());
    mode(&logs, 0o700);
    let held = open(&logs);
    assert!(Follow::open(&logs).is_err());
    drop(held);
    open(&logs);
}

#[test]
fn a_lock_that_is_held_for_a_moment_is_waited_for() {
    let logs = logs("moment");
    let held = open(&logs);
    let release = thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        drop(held);
    });

    open(&logs);

    release.join().unwrap();
}

/// Killed when it goes out of scope.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_program_flags_within_3_seconds_while_the_log_grows() {
    let logs = logs("program");
    put(&logs, "a", META);
    let mut child = Command::new(ANALYZER)
        .arg("follow")
        .arg(&logs)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let out = child.stdout.take().unwrap();
    let _running = Running(child);
    let (sender, lines) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            let _ = sender.send(line);
        }
    });

    let mut fourth = None;
    let mut printed = None;
    for number in 0..60 {
        put(&logs, "a", &failure("a", number));
        if number == 3 {
            fourth = Some(Instant::now());
        }
        if let Ok(line) = lines.recv_timeout(Duration::from_millis(100)) {
            printed = Some(line);
            break;
        }
    }

    assert!(fourth.unwrap().elapsed() < Duration::from_secs(3));
    assert!(printed.unwrap().contains("repeat-failure"));
}

#[test]
fn a_flag_is_not_in_the_file_before_it_is_printed() {
    let logs = logs("order");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..4)));
    // A full pipe that nobody reads, so that printing does not return.
    let (mut reader, writer) = std::io::pipe().unwrap();
    let mut filler = writer.try_clone().unwrap();
    let filling = thread::spawn(move || {
        let _ = filler.write_all(&[b'.'; 4 << 20]);
    });
    thread::sleep(Duration::from_millis(500));
    let running = Running(
        Command::new(ANALYZER)
            .arg("follow")
            .arg(&logs)
            .stdout(writer)
            .spawn()
            .unwrap(),
    );
    thread::sleep(Duration::from_secs(3));

    assert!(written(&logs, "a").is_empty());

    drop(running);
    assert_eq!(look(&mut open(&logs)), ["a repeat-failure"]);
    let mut left = Vec::new();
    reader.read_to_end(&mut left).unwrap();
    filling.join().unwrap();
}

#[test]
fn the_program_ends_with_2_if_it_cannot_follow() {
    let output = Command::new(ANALYZER)
        .args(["follow", "no-such-folder"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("cannot follow: "));
}

#[test]
fn a_file_that_is_empty_so_far_is_waited_for() {
    let logs = logs("empty");
    put(&logs, "a", "");
    let mut follow = open(&logs);
    assert!(take(&mut follow).messages.is_empty());

    put(&logs, "a", &format!("{META}{}", failures("a", 0..4)));

    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn an_unfinished_line_of_the_flags_is_cut_off_at_the_start() {
    let logs = logs("cut-at-start");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..3)));
    let there = "{\"format\":1}\n{\"flag\":\"rep";
    fs::write(flags_path(&logs, "a"), there).unwrap();

    take(&mut open(&logs));

    let text = fs::read_to_string(flags_path(&logs, "a")).unwrap();
    assert_eq!(text, "{\"format\":1}\n");
}

#[test]
fn small_lines_after_a_long_one_wait_for_the_next_turn() {
    let logs = logs("after-long");
    let long = filler((4 << 20) + 100);
    let small = filler(1 << 20).repeat(6);
    let text = format!("{META}{long}{small}{}", failures("a", 0..4));
    put(&logs, "a", &text);
    let mut follow = open(&logs);

    // The meta record, the long line, then 4 MiB of the small ones.
    for _ in 0..3 {
        assert!(look(&mut follow).is_empty());
    }
    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn a_nesting_too_deep_in_the_end_of_the_run_is_flagged() {
    let logs = logs("deep-end");
    let mut canonical = json!({});
    for _ in 0..6 {
        canonical = json!({"multi": {"actions": [canonical]}});
    }
    let patch = json!({"trajectory": {"status": "completed"},
        "action": {"action_id": "c", "canonical": canonical}});
    put(&logs, "a", &format!("{META}{}", event("a", "end", patch)));
    let mut follow = open(&logs);

    assert_eq!(look(&mut follow), ["a log-incomplete"]);
    assert_eq!(written(&logs, "a"), ["format 1", "log-incomplete", "done"]);
}

#[test]
fn an_unfinished_line_rewritten_at_the_same_length_is_read() {
    let logs = logs("same-length");
    let begun = format!("{META}{}", failures("a", 0..3));
    let last = failure("a", 3);
    put(&logs, "a", &format!("{begun}{}", "x".repeat(last.len())));
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());
    assert!(look(&mut follow).is_empty());

    let log = logs.join("a/log.atif-e.jsonl");
    fs::write(&log, format!("{begun}{last}")).unwrap();
    let file = OpenOptions::new().write(true).open(&log).unwrap();
    let later = SystemTime::now() + Duration::from_secs(2);
    file.set_modified(later).unwrap();

    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn an_unfinished_line_that_has_not_changed_is_waited_for() {
    let logs = logs("waiting-same");
    let begun = format!("{META}{}", failures("a", 0..3));
    let last = failure("a", 3);
    let log = logs.join("a/log.atif-e.jsonl");
    put(&logs, "a", &format!("{begun}{}", "x".repeat(last.len())));
    let old = fs::metadata(&log).unwrap().modified().unwrap();
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());
    assert!(look(&mut follow).is_empty());

    // Same length and time: the unfinished line is not read again.
    fs::write(&log, format!("{begun}{last}")).unwrap();
    let file = OpenOptions::new().write(true).open(&log).unwrap();
    file.set_modified(old).unwrap();
    assert!(look(&mut follow).is_empty());

    // A newer time is looked at, even at the same length.
    file.set_modified(old + Duration::from_secs(2)).unwrap();
    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn a_waiting_line_that_grows_with_the_same_time_is_read() {
    let logs = logs("waiting-grows");
    let begun = format!("{META}{}", failures("a", 0..3));
    let last = failure("a", 3);
    let (head, tail) = last.split_at(last.len() / 2);
    let log = logs.join("a/log.atif-e.jsonl");
    put(&logs, "a", &format!("{begun}{head}"));
    let old = fs::metadata(&log).unwrap().modified().unwrap();
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());
    assert!(look(&mut follow).is_empty());

    put(&logs, "a", tail);
    let file = OpenOptions::new().write(true).open(&log).unwrap();
    file.set_modified(old).unwrap();
    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn a_waiting_line_that_was_read_clears_the_wait() {
    let logs = logs("waiting-cleared");
    let prefix = format!("{META}{}", failures("a", 0..3));
    let line = filler(64);
    let last = failure("a", 3);
    let log = logs.join("a/log.atif-e.jsonl");
    put(
        &logs,
        "a",
        &format!("{prefix}{}", "x".repeat(line.len() + last.len())),
    );
    let old = fs::metadata(&log).unwrap().modified().unwrap();
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());
    assert!(look(&mut follow).is_empty());

    // Same length, new time: one whole line is read and an unfinished rest waits.
    fs::write(&log, format!("{prefix}{line}{}", "x".repeat(last.len()))).unwrap();
    let file = OpenOptions::new().write(true).open(&log).unwrap();
    file.set_modified(old + Duration::from_secs(2)).unwrap();
    assert!(look(&mut follow).is_empty());

    // The old time and length are looked at again: the rest is a whole line now.
    fs::write(&log, format!("{prefix}{line}{last}")).unwrap();
    let file = OpenOptions::new().write(true).open(&log).unwrap();
    file.set_modified(old).unwrap();
    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn a_log_that_could_not_be_opened_is_tried_again_unchanged() {
    let logs = logs("unopened");
    let run = format!("{META}{}{}", failures("a", 0..4), end("a"));
    put(&logs, "a", &run);
    let log = logs.join("a/log.atif-e.jsonl");
    mode(&log, 0o000);
    let mut follow = open(&logs);
    let refused = take(&mut follow);
    assert_eq!(refused.messages, ["run a: cannot read its log"]);
    assert!(refused.flags.is_empty(), "{:?}", refused.flags);

    // Only the mode changes: the length and the time stay.
    mode(&log, 0o600);
    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn a_file_without_a_line_end_that_is_not_ours_is_left_as_it_is() {
    let logs = logs("foreign-unfinished");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..4)));
    fs::write(flags_path(&logs, "a"), "my notes").unwrap();

    let looked = take(&mut open(&logs));

    assert!(looked.flags.is_empty());
    assert_eq!(looked.messages.len(), 1, "{:?}", looked.messages);
    let text = fs::read_to_string(flags_path(&logs, "a")).unwrap();
    assert_eq!(text, "my notes");
}

#[test]
fn an_unfinished_first_line_of_the_flags_is_written_again() {
    let logs = logs("unfinished-first");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..4)));
    fs::write(flags_path(&logs, "a"), "{\"format\":1}").unwrap();

    assert_eq!(look(&mut open(&logs)), ["a repeat-failure"]);
    assert_eq!(written(&logs, "a"), ["format 1", "repeat-failure"]);
}

#[test]
fn a_run_folder_that_others_can_write_to_is_refused() {
    let logs = logs("open-run");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..4)));
    mode(&logs.join("a"), 0o722);
    let mut follow = open(&logs);

    let looked = take(&mut follow);

    assert!(looked.flags.is_empty());
    assert_eq!(looked.messages.len(), 1, "{:?}", looked.messages);
    assert!(!flags_path(&logs, "a").exists());
}

#[test]
fn logs_that_others_can_write_to_later_are_not_followed() {
    let logs = logs("open-later");
    let mut follow = open(&logs);
    put(&logs, "a", &format!("{META}{}", failures("a", 0..4)));
    mode(&logs, 0o722);

    let looked = take(&mut follow);

    assert!(looked.flags.is_empty());
    assert_eq!(looked.messages, ["cannot use LOGS"]);
    mode(&logs, 0o700);
    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn a_run_id_may_have_as_many_as_the_limit_and_no_more() {
    let logs = logs("id-length");
    let (most, over) = ("a".repeat(100), "b".repeat(101));
    for run in [&most, &over] {
        put(&logs, run, &format!("{META}{}", failures(run, 0..4)));
    }

    let looked = take(&mut open(&logs));

    assert_eq!(looked.flags.len(), 1, "{:?}", looked.flags);
    assert!(looked.flags[0].contains(&most));
    assert_eq!(looked.messages.len(), 1, "{:?}", looked.messages);
}

#[test]
fn a_log_cut_back_by_one_byte_is_read_again() {
    let logs = logs("one-byte");
    let text = format!("{META}{}", failures("a", 0..4));
    let longer = format!("{META}{}", filler(text.len() - META.len()));
    assert_eq!(longer.len(), text.len() + 1);
    put(&logs, "a", &longer);
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());

    fs::write(logs.join("a/log.atif-e.jsonl"), text).unwrap();

    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn a_foreign_file_that_appears_later_is_left_as_it_is() {
    let logs = logs("foreign-later");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..3)));
    let mut follow = open(&logs);
    take(&mut follow);
    fs::write(flags_path(&logs, "a"), "{\"format\":2}\n").unwrap();
    put(&logs, "a", &failure("a", 3));

    let looked = take(&mut follow);

    assert_eq!(looked.messages.len(), 1, "{:?}", looked.messages);
    let text = fs::read_to_string(flags_path(&logs, "a")).unwrap();
    assert_eq!(text, "{\"format\":2}\n");
}

#[test]
fn what_is_in_a_file_that_could_not_be_read_at_first_is_not_added_again() {
    let logs = logs("read-later");
    let text = format!("{META}{}{}", failures("a", 0..4), end("a"));
    put(&logs, "a", &text);
    fs::create_dir(flags_path(&logs, "a")).unwrap();
    let mut follow = open(&logs);
    assert_eq!(look(&mut follow), ["a repeat-failure"]);

    fs::remove_dir(flags_path(&logs, "a")).unwrap();
    let there = "{\"format\":1}\n{\"flag\":\"repeat-failure\"}\n{\"done\":true}\n";
    fs::write(flags_path(&logs, "a"), there).unwrap();
    take(&mut follow);

    let records = ["format 1", "repeat-failure", "done"];
    assert_eq!(written(&logs, "a"), records);
}

#[test]
fn a_flags_file_is_read_up_to_64_kib() {
    let logs = logs("flags-size");
    let header = "{\"format\":1}\n";
    for (run, size) in [("most", 64 << 10), ("over", (64 << 10) + 1)] {
        put(&logs, run, &format!("{META}{}", failures(run, 0..4)));
        let pad = "y".repeat(size - header.len() - r#"{"pad":""}"#.len() - 1);
        let text = format!("{header}{{\"pad\":\"{pad}\"}}\n");
        assert_eq!(text.len(), size);
        fs::write(flags_path(&logs, run), text).unwrap();
    }

    let looked = take(&mut open(&logs));

    assert_eq!(looked.flags.len(), 1, "{:?}", looked.flags);
    assert!(looked.flags[0].contains("most"));
    assert_eq!(looked.messages.len(), 1, "{:?}", looked.messages);
}

#[test]
fn the_file_names_the_run_by_its_folder() {
    let logs = logs("folder-name");
    let patch = json!({"extensions": {"dev.oakprow.harbormaster": {"run_id": "other"}}});
    let first = event("a", "s", json!({ "trajectory": patch }));
    put(&logs, "a", &format!("{META}{first}{}", failures("a", 0..4)));

    take(&mut open(&logs));

    let text = fs::read_to_string(flags_path(&logs, "a")).unwrap();
    assert!(text.contains(r#""run":"a""#), "{text}");
    assert!(!text.contains("other"), "{text}");
}

#[test]
fn an_event_id_of_the_writer_is_printed() {
    let logs = logs("writer-id");
    let results: String = (1..=4)
        .map(|number| {
            let line = failure("a", number);
            line.replace(&format!(r#""b{number}""#), &format!(r#""b689#{number}""#))
        })
        .collect();
    put(&logs, "a", &format!("{META}{results}"));

    let looked = take(&mut open(&logs));

    assert_eq!(
        looked.flags,
        [r#"{"flag":"repeat-failure","run":"a","event_id":"b689#4","count":4}"#]
    );
}

#[test]
fn an_event_id_may_have_as_many_as_the_limit_and_no_more() {
    for (length, printed) in [(100, true), (101, false), (5000, false)] {
        let logs = logs(&format!("event-id-{length}"));
        let id = "k".repeat(length);
        let results: String = (1..=4)
            .map(|number| {
                let line = failure("a", number);
                line.replace(&format!(r#""b{number}""#), &format!(r#""{id}""#))
            })
            .collect();
        put(&logs, "a", &format!("{META}{results}"));

        let looked = take(&mut open(&logs));

        let flag: Value = serde_json::from_str(&looked.flags[0]).unwrap();
        let expected = printed.then_some(id.as_str());
        assert_eq!(flag["event_id"].as_str(), expected, "{length}");
    }
}

#[test]
fn a_run_folder_removed_during_a_look_is_not_reported() {
    let logs = logs("removed-during");
    for run in ["a", "b"] {
        put(&logs, run, &format!("{META}{}", failures(run, 0..4)));
    }
    let mut printed = 0;

    let messages = open(&logs).look(|_| {
        printed += 1;
        let _ = fs::remove_dir_all(logs.join("b"));
    });

    assert_eq!(printed, 1);
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn an_end_that_could_not_be_written_after_a_flag_is_written_later() {
    let logs = logs("end-later");
    put(&logs, "a", &format!("{META}{}", failures("a", 0..4)));
    let mut follow = open(&logs);
    assert_eq!(look(&mut follow), ["a repeat-failure"]);
    mode(&flags_path(&logs, "a"), 0o400);
    put(&logs, "a", &end("a"));
    assert_eq!(take(&mut follow).messages.len(), 1);
    assert_eq!(written(&logs, "a"), ["format 1", "repeat-failure"]);

    mode(&flags_path(&logs, "a"), 0o600);
    take(&mut follow);

    let records = ["format 1", "repeat-failure", "done"];
    assert_eq!(written(&logs, "a"), records);
}

/// Four failures of one command, each in an event of this id.
fn failures_in_event(run: &str, id: &str) -> String {
    (0..4)
        .map(|number| {
            let action = json!({"action_id": format!("c{number}"), "name": "shell",
                "errored": true, "canonical": {"shell_command": {"command": "cargo test"}}});
            event(run, id, json!({ "action": action }))
        })
        .collect()
}

#[test]
fn an_event_id_with_another_mark_is_left_out() {
    for (name, id) in [("space", "bad id"), ("slash", "bad/id"), ("plus", "bad+id")] {
        let logs = logs(&format!("event-{name}"));
        put(&logs, "a", &format!("{META}{}", failures_in_event("a", id)));

        assert_eq!(
            take(&mut open(&logs)).flags,
            [r#"{"flag":"repeat-failure","run":"a","count":4}"#]
        );
    }
}

#[test]
fn an_event_id_may_hold_dots_underscores_colons_dashes_and_a_hash() {
    let logs = logs("event-marks");
    let text = failures_in_event("a", "Ev-1_a:b.c#");
    put(&logs, "a", &format!("{META}{text}"));

    assert_eq!(
        take(&mut open(&logs)).flags,
        [r#"{"flag":"repeat-failure","run":"a","event_id":"Ev-1_a:b.c#","count":4}"#]
    );
}

#[test]
fn a_run_id_may_hold_dots_underscores_colons_and_dashes() {
    let logs = logs("run-marks");
    let run = "Run-1_a:b.c";
    put(&logs, run, &format!("{META}{}", failures(run, 0..4)));

    assert_eq!(look(&mut open(&logs)), [format!("{run} repeat-failure")]);
}

#[test]
fn a_run_folder_with_a_hash_is_skipped() {
    let logs = logs("run-hash");
    put(&logs, "a#b", &format!("{META}{}", failures("a#b", 0..4)));

    let looked = take(&mut open(&logs));

    assert!(looked.flags.is_empty());
    assert_eq!(
        looked.messages,
        ["a folder with a name that is no run id is skipped"]
    );
}

#[test]
fn a_log_that_replaces_one_that_is_not_atif_is_followed() {
    let logs = logs("refused-replaced");
    put(&logs, "a", "not a log\n");
    let mut follow = open(&logs);
    assert!(look(&mut follow).is_empty());

    let next = logs.join("a/next");
    fs::write(&next, format!("{META}{}", failures("a", 0..4))).unwrap();
    fs::rename(&next, logs.join("a/log.atif-e.jsonl")).unwrap();

    assert_eq!(look(&mut follow), ["a repeat-failure"]);
}

#[test]
fn a_log_that_is_not_atif_says_so() {
    let logs = logs("not-atif");
    put(&logs, "a", "not a log\n");

    assert_eq!(
        take(&mut open(&logs)).messages,
        ["run a: its log is not an ATIF 2 events log"]
    );
}
