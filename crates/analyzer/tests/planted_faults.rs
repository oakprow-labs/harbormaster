use std::path::Path;

use harbormaster_analyzer::{Flag, Kind, Rules};
use harbormaster_atif::Reader;
use serde_json::{Value, json};

const META: &str =
    r#"{"type":"meta","meta":{"schema_version":"ATIF-v2.0","document_type":"events"}}"#;

#[derive(Default)]
struct Log {
    lines: Vec<String>,
    calls: u32,
}

impl Log {
    fn event(&mut self, trajectory: &str, mut event: Value) {
        event["event_id"] = json!(format!("e{}", self.lines.len()));
        let record = json!({"type": "event", "trajectory_id": trajectory, "event": event});
        self.lines.push(record.to_string());
    }

    fn action(&mut self, action: Value) {
        self.event("run", json!({ "action": action }));
    }

    fn call(&mut self, mut action: Value, result: Value) {
        self.calls += 1;
        let id = json!(format!("c{}", self.calls));
        action["action_id"] = id.clone();
        self.action(action);
        if !result.is_null() {
            let mut result = result;
            result["action_id"] = id;
            self.action(result);
        }
    }

    fn fail(&mut self, command: &str, times: u32) {
        for _ in 0..times {
            self.call(shell(command), json!({"errored": true}));
        }
    }

    fn trajectory(&mut self, patch: Value) {
        self.event("run", json!({ "trajectory": patch }));
    }

    fn read(&self) -> (Vec<Flag>, Rules) {
        let text = format!("{META}\n{}\n", self.lines.join("\n"));
        let mut reader = Reader::new(text.as_bytes());
        let mut rules = Rules::new();
        let mut flags = Vec::new();
        while let Some(entry) = reader.next_entry().unwrap() {
            flags.extend(rules.take(&entry));
        }
        (flags, rules)
    }

    fn kinds(&self) -> Vec<Kind> {
        self.read().0.iter().map(|flag| flag.flag).collect()
    }
}

fn shell(command: &str) -> Value {
    json!({"name": "shell", "arguments": {"command": command},
        "canonical": {"shell_command": {"command": command}}})
}

fn start(log: &mut Log, command: &str, task: &str) {
    log.call(
        shell(command),
        json!({"task_detached": true, "task_id": task}),
    );
}

fn end(log: &mut Log, task: &str, errored: bool) {
    let id = format!("{task}-end");
    log.action(json!({"action_id": id, "name": "task_end", "task_id": task, "errored": errored}));
}

/// ADR 0163: "`repeat-failure` at 4 failures, reset by a success of the
/// action or any successful file change." The source says `parts` is "The
/// action's canonical form and those inside it."
#[test]
fn a_file_change_inside_the_second_action_of_a_multi_resets_repeat_failure() {
    let mut log = Log::default();
    log.fail("cargo test", 3);
    let multi = json!({"multi": {"actions": [
        {"shell_command": {"command": "true"}},
        {"file_delete": {"path": "a"}}
    ]}});
    log.call(
        json!({"name": "change", "canonical": multi}),
        json!({"errored": false}),
    );
    log.fail("cargo test", 1);

    assert_eq!(log.kinds(), []);
}

/// ADR 0163: "The one put in or changed longest ago is forgotten first."
#[test]
fn a_background_task_put_again_is_forgotten_last() {
    let mut log = Log::default();
    log.fail("cargo test", 3);
    start(&mut log, "cargo test", "bg");
    start(&mut log, "cargo test", "bg");
    for i in 0..999 {
        start(&mut log, "sleep", &format!("t{i}"));
    }
    // Putting bg again at the limit changes its age and forgets nobody.
    start(&mut log, "cargo test", "bg");
    assert_eq!(log.kinds(), []);

    // t0 is still remembered: its end belongs to its start, not a new action.
    let before = log.read().1.summary().actions;
    end(&mut log, "t0", true);
    assert_eq!(log.read().1.summary().actions, before);

    // With the limit reached again, t1 is the oldest and goes; bg stays.
    start(&mut log, "sleep", "fill");
    start(&mut log, "sleep", "extra");
    end(&mut log, "bg", true);

    assert_eq!(log.kinds(), [Kind::LogIncomplete, Kind::RepeatFailure]);
}

/// ADR 0176: "The reader ... reads multi four deep", and "An exit code or a
/// file change nested more than 4 deep is not seen." ADR 0163: "reset by a
/// success of the action or any successful file change."
#[test]
fn a_file_change_inside_a_nested_multi_resets_repeat_failure() {
    let mut log = Log::default();
    log.fail("cargo test", 3);
    let multi = json!({"multi": {"actions": [
        {"multi": {"actions": [
            {"file_delete": {"path": "a"}}
        ]}}
    ]}});
    log.call(
        json!({"name": "change", "canonical": multi}),
        json!({"errored": false}),
    );
    log.fail("cargo test", 1);

    assert_eq!(log.kinds(), []);
}

/// ADR 0163: "An action failed if it has `errored: true`, an `error` or a
/// canonical exit code other than 0." ADR 0176: "The reader ... reads multi
/// four deep", and an exit code nested more than 4 deep is not seen.
#[test]
fn a_nonzero_exit_code_inside_a_nested_multi_is_a_failure() {
    let mut log = Log::default();
    log.action(json!({
        "action_id": "c1",
        "canonical": {"multi": {"actions": [
            {"multi": {"actions": [
                {"shell_command": {"command": "false", "exit_code": 1}}
            ]}}
        ]}}
    }));

    assert_eq!(log.read().1.summary().failed, 1);
}

/// ADR 0163: "An action failed if it has `errored: true`, an `error` or a
/// canonical exit code other than 0."
#[test]
fn a_nonzero_exit_code_after_a_zero_in_a_multi_is_a_failure() {
    let mut log = Log::default();
    log.action(json!({
        "action_id": "c1",
        "canonical": {"multi": {"actions": [
            {"shell_command": {"command": "true", "exit_code": 0}},
            {"shell_command": {"command": "false", "exit_code": 1}}
        ]}}
    }));

    assert_eq!(log.read().1.summary().failed, 1);
}

/// ADR 0163: "Two actions are the same in one trajectory if they have the
/// same shell command and noted size of it, or else the same name, logged
/// arguments and noted argument sizes. The name and the arguments may come in
/// different records."
#[test]
fn a_result_with_arguments_does_not_hide_the_shell_command() {
    let mut log = Log::default();
    for i in 0..4 {
        log.call(
            shell("cargo test"),
            json!({"errored": true, "arguments": {"result": i}}),
        );
    }

    assert_eq!(log.kinds(), [Kind::RepeatFailure]);
}

/// The existing `rules::gaps_take_the_largest_count_of_a_run_and_add_what_was_skipped`
/// and ADR 0163: "`log-incomplete` for a cut, ... 10 unreadable lines ...
/// Each once per run." A later smaller report does not take back a gap.
#[test]
fn gaps_keep_the_largest_reported_count_when_a_later_report_is_smaller() {
    let ours = |cut: u32, unreadable: u32| json!({"extensions": {"dev.oakprow.harbormaster": {"cut": cut, "unreadable": unreadable}}});
    let mut log = Log::default();
    log.trajectory(ours(5, 4));
    log.trajectory(ours(2, 3));

    assert_eq!(log.read().1.summary().gaps, 9);
}

/// ADR 0162: "Each subagent is a trajectory of its own" and "Our own fields
/// are under `dev.oakprow.harbormaster`." The run id of the log is not the
/// trajectory id of a subagent.
#[test]
fn a_subagent_event_keeps_the_run_id_of_the_log() {
    let mut log = Log::default();
    let patch = json!({"extensions": {"dev.oakprow.harbormaster": {"run_id": "r-1"}}});
    log.trajectory(patch);
    for _ in 0..4 {
        let mut action = shell("cargo test");
        action["errored"] = json!(true);
        log.event("run/sub", json!({"action": action}));
    }

    let (flags, _) = log.read();
    assert_eq!(flags.len(), 1);
    assert_eq!(flags[0].run.as_deref(), Some("r-1"));
    assert_eq!(flags[0].trajectory.as_deref(), Some("run/sub"));
}

#[cfg(unix)]
mod following {
    use std::fs::{self, OpenOptions, Permissions};
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use harbormaster_analyzer::Follow;
    use serde_json::{Value, json};

    const META: &str = concat!(
        r#"{"type":"meta","meta":{"schema_version":"ATIF-v2.0","document_type":"events"}}"#,
        "\n",
    );

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn logs(name: &str) -> PathBuf {
        let logs = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "planted-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&logs);
        fs::create_dir_all(&logs).unwrap();
        fs::set_permissions(&logs, Permissions::from_mode(0o700)).unwrap();
        logs
    }

    fn event(trajectory: &str, id: &str, mut payload: Value) -> String {
        payload["event_id"] = json!(id);
        let record = json!({"type": "event", "trajectory_id": trajectory, "event": payload});
        format!("{record}\n")
    }

    fn failure(run: &str, number: usize, id: &str) -> String {
        let action = json!({"action_id": format!("c{number}"), "name": "shell", "errored": true,
            "canonical": {"shell_command": {"command": "cargo test"}}});
        event(run, id, json!({ "action": action }))
    }

    fn put(logs: &Path, run: &str, text: &str) {
        let folder = logs.join(run);
        fs::create_dir_all(&folder).unwrap();
        fs::set_permissions(&folder, Permissions::from_mode(0o700)).unwrap();
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(folder.join("log.atif-e.jsonl"))
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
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

    /// ADR 0176: "A run or event id is printed only if it is at most 100 of
    /// ASCII letters, digits, `.`, `_`, `:` and `-`; an event id may also hold
    /// `#`. Any other id is left out, not cut."
    #[test]
    fn an_event_id_with_a_space_is_left_out() {
        let logs = logs("event-space");
        let text: String = (0..4)
            .map(|number| failure("a", number, "bad id"))
            .collect();
        put(&logs, "a", &format!("{META}{text}"));
        let mut follow = Follow::open(&logs).unwrap();

        let looked = take(&mut follow);

        assert_eq!(
            looked.flags,
            [r#"{"flag":"repeat-failure","run":"a","count":4}"#]
        );
    }

    /// ADR 0176: "A run or event id is printed only if it is at most 100 of
    /// ASCII letters, digits, `.`, `_`, `:` and `-`; an event id may also hold
    /// `#`." SPEC: "A folder is skipped if its name is not at most 100 of
    /// ASCII letters, digits, `.`, `_`, `:` and `-`."
    #[test]
    fn a_run_id_may_hold_dots_underscores_colons_and_dashes() {
        let logs = logs("run-marks");
        let run = "run-1_a:b.c";
        let text: String = (0..4)
            .map(|number| failure(run, number, &format!("b{number}")))
            .collect();
        put(&logs, run, &format!("{META}{text}"));
        let mut follow = Follow::open(&logs).unwrap();

        let looked = take(&mut follow);

        assert_eq!(
            looked.flags,
            [r#"{"flag":"repeat-failure","run":"run-1_a:b.c","event_id":"b3","count":4}"#]
        );
    }

    /// ADR 0176: "an event id may also hold `#`", in addition to ASCII
    /// letters, digits, `.`, `_`, `:` and `-`.
    #[test]
    fn an_event_id_may_hold_dots_underscores_colons_dashes_and_a_hash() {
        let logs = logs("event-marks");
        let text: String = (0..4)
            .map(|number| failure("a", number, "ev-1_a:b.c#"))
            .collect();
        put(&logs, "a", &format!("{META}{text}"));
        let mut follow = Follow::open(&logs).unwrap();

        let looked = take(&mut follow);

        assert_eq!(
            looked.flags,
            [r#"{"flag":"repeat-failure","run":"a","event_id":"ev-1_a:b.c#","count":4}"#]
        );
    }

    /// ADR 0176: "A run or event id is printed only if it is at most 100 of
    /// ASCII letters, digits, `.`, `_`, `:` and `-`; an event id may also hold
    /// `#`." SPEC: "A folder is skipped if its name is not at most 100 of
    /// ASCII letters, digits, `.`, `_`, `:` and `-`."
    #[test]
    fn a_run_folder_with_a_hash_is_skipped() {
        let logs = logs("run-hash");
        let text: String = (0..4)
            .map(|number| failure("a#b", number, &format!("b{number}")))
            .collect();
        put(&logs, "a#b", &format!("{META}{text}"));
        let mut follow = Follow::open(&logs).unwrap();

        let looked = take(&mut follow);

        assert!(looked.flags.is_empty());
        assert_eq!(
            looked.messages,
            ["a folder with a name that is no run id is skipped"]
        );
    }

    /// ADR 0176: "A run or event id is printed only if it is at most 100 of
    /// ASCII letters, digits, `.`, `_`, `:` and `-`; an event id may also hold
    /// `#`. Any other id is left out, not cut."
    #[test]
    fn an_event_id_with_a_slash_is_left_out() {
        let logs = logs("event-slash");
        let text: String = (0..4)
            .map(|number| failure("a", number, "bad/id"))
            .collect();
        put(&logs, "a", &format!("{META}{text}"));
        let mut follow = Follow::open(&logs).unwrap();

        let looked = take(&mut follow);

        assert_eq!(
            looked.flags,
            [r#"{"flag":"repeat-failure","run":"a","count":4}"#]
        );
    }

    /// `Reading::read`: "The error says in our words what is wrong." A log
    /// that is not an ATIF 2 events log is not an unreadable file.
    #[test]
    fn a_log_that_is_not_atif_says_so() {
        let logs = logs("not-atif");
        put(&logs, "a", "not a log\n");
        let mut follow = Follow::open(&logs).unwrap();

        let looked = take(&mut follow);

        assert!(looked.flags.is_empty());
        assert_eq!(
            looked.messages,
            ["run a: its log is not an ATIF 2 events log"]
        );
    }
}

/// `main.rs`: "usage: harbormaster-analyzer check LOG / follow LOGS", and
/// `docs/SPEC.md` names only those two commands.
#[test]
fn an_unknown_command_is_refused() {
    let log = Path::new(env!("CARGO_MANIFEST_DIR")).join("../atif/tests/data/good.atif-e.jsonl");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_harbormaster-analyzer"))
        .args(["unknown", log.to_str().unwrap()])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("usage:"),
        "{:?}",
        String::from_utf8_lossy(&output.stderr)
    );
}
