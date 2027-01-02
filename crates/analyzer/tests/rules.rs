use harbormaster_analyzer::{Flag, Kind, Rules, shown};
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

    /// A call, and its result if `result` is not null.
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

fn failed() -> Value {
    json!({"errored": true})
}

fn worked() -> Value {
    json!({"errored": false})
}

fn write() -> Value {
    json!({"name": "edit", "arguments": {"file_path": "a"},
        "canonical": {"file_write": {"path": "a"}}})
}

#[test]
fn repeat_failure_comes_at_the_fourth_failure() {
    for (times, expected) in [
        (3, vec![]),
        (4, vec![Kind::RepeatFailure]),
        (5, vec![Kind::RepeatFailure]),
    ] {
        let mut log = Log::default();
        log.fail("cargo test", times);
        assert_eq!(log.kinds(), expected, "{times}");
    }
    let mut log = Log::default();
    log.fail("cargo test", 4);
    let flag = &log.read().0[0];
    assert_eq!(flag.count, 4);
    assert_eq!(flag.run.as_deref(), Some("run"));
    assert_eq!(flag.trajectory.as_deref(), Some("run"));
    assert_eq!(flag.event_id.as_deref(), Some("e7"));
    assert_eq!(flag.name.as_deref(), Some("shell"));
    assert_eq!(flag.command.as_deref(), Some("cargo test"));
}

#[test]
fn fix_loop_comes_at_the_tenth_failure_although_files_change() {
    for (times, expected) in [
        (9, vec![]),
        (10, vec![Kind::FixLoop]),
        (11, vec![Kind::FixLoop]),
    ] {
        let mut log = Log::default();
        for _ in 0..times {
            log.fail("cargo test", 1);
            log.call(write(), worked());
        }
        assert_eq!(log.kinds(), expected, "{times}");
    }
}

#[test]
fn a_success_of_the_action_resets_both_counts() {
    let mut log = Log::default();
    for _ in 0..4 {
        log.fail("cargo test", 3);
        log.call(shell("cargo test"), worked());
    }
    assert_eq!(log.kinds(), []);
}

#[test]
fn a_success_of_another_action_resets_nothing() {
    let mut log = Log::default();
    log.fail("cargo test", 3);
    log.call(shell("ls"), worked());
    log.fail("cargo test", 1);
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);
}

#[test]
fn a_successful_file_change_resets_repeat_failure() {
    let changes = [
        json!({"file_write": {"path": "a"}}),
        json!({"file_move": {"source": "a", "destination": "b"}}),
        json!({"file_delete": {"path": "a"}}),
        json!({"multi": {"actions": [{"file_delete": {"path": "a"}}]}}),
    ];
    for canonical in changes {
        for (result, expected) in [
            (worked(), vec![]),
            (failed(), vec![Kind::RepeatFailure]),
            (json!({}), vec![Kind::RepeatFailure]),
        ] {
            let mut log = Log::default();
            log.fail("cargo test", 3);
            log.call(json!({"name": "change", "canonical": canonical}), result);
            log.fail("cargo test", 1);
            assert_eq!(log.kinds(), expected, "{canonical}");
        }
    }
}

#[test]
fn an_unknown_outcome_neither_counts_nor_resets() {
    let mut log = Log::default();
    log.fail("cargo test", 3);
    log.call(shell("cargo test"), Value::Null);
    log.call(shell("cargo test"), json!({"output": [{"text": "ok"}]}));
    assert_eq!(log.kinds(), []);
    log.fail("cargo test", 1);
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);
    let summary = log.read().1.summary();
    assert_eq!(
        (summary.actions, summary.failed, summary.unknown),
        (6, 4, 2)
    );
}

#[test]
fn an_error_or_an_exit_code_decides_the_outcome() {
    for (result, fails) in [
        (json!({"error": {"code": "timeout"}}), true),
        (
            json!({"errored": false, "error": {"code": "timeout"}}),
            true,
        ),
        (
            json!({"canonical": {"shell_command": {"exit_code": 1}}}),
            true,
        ),
        (
            json!({"errored": false, "canonical": {"shell_command": {"exit_code": 2}}}),
            true,
        ),
        (
            json!({"canonical": {"shell_command": {"exit_code": 0}}}),
            false,
        ),
    ] {
        let mut log = Log::default();
        log.fail("cargo test", 3);
        log.call(shell("cargo test"), result.clone());
        assert_eq!(!log.kinds().is_empty(), fails, "{result}");
        assert_eq!(log.read().1.summary().unknown, 0, "{result}");
    }
}

#[test]
fn a_second_result_of_an_action_does_not_count_again() {
    let mut log = Log::default();
    for _ in 0..3 {
        log.fail("cargo test", 1);
        let mut again = shell("cargo test");
        again["action_id"] = json!(format!("c{}", log.calls));
        again["errored"] = json!(true);
        log.action(again);
    }
    assert_eq!(log.kinds(), []);
    assert_eq!(log.read().1.summary().actions, 3);
}

#[test]
fn actions_in_a_step_count_too() {
    let mut log = Log::default();
    for _ in 0..4 {
        let mut action = shell("cargo test");
        action["errored"] = json!(true);
        log.event("run", json!({"step": {"actions": [action]}}));
    }
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);

    // An event may have an action beside its step.
    let mut log = Log::default();
    for _ in 0..2 {
        let mut action = shell("cargo test");
        action["errored"] = json!(true);
        log.event(
            "run",
            json!({"action": action, "step": {"actions": [action]}}),
        );
    }
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);
}

#[test]
fn every_action_of_a_step_counts() {
    let mut log = Log::default();
    for _ in 0..4 {
        let mut first = shell("true");
        first["errored"] = json!(false);
        let mut second = shell("cargo test");
        second["errored"] = json!(true);
        log.event("run", json!({"step": {"actions": [first, second]}}));
    }
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);
}

#[test]
fn errored_is_a_failure_although_the_exit_code_is_0() {
    let mut action = shell("cargo test");
    action["canonical"]["shell_command"]["exit_code"] = json!(0);
    action["errored"] = json!(true);
    let mut log = Log::default();
    log.action(action);

    assert_eq!(log.read().1.summary().failed, 1);
}

#[test]
fn another_description_or_time_limit_is_the_same_command() {
    let mut log = Log::default();
    for i in 0..4 {
        let mut action = shell("cargo test");
        action["name"] = json!(format!("shell-{i}"));
        action["arguments"]["description"] = json!(format!("try {i}"));
        action["arguments"]["timeout"] = json!(i);
        log.call(action, failed());
    }
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);
}

#[test]
fn other_actions_are_the_same_by_name_arguments_and_noted_sizes() {
    let read = |name: &str, path: &str, bytes: u32| {
        json!({"name": name, "arguments": {"path": path},
            "modified_fields": {"arguments.path": {"truncation": {"original_bytes": bytes}}}})
    };
    let cases = [
        (read("read", "a", 9), true),
        (read("open", "a", 9), false),
        (read("read", "b", 9), false),
        (read("read", "a", 8), false),
    ];
    for (last, same) in cases {
        let mut log = Log::default();
        for _ in 0..3 {
            log.call(read("read", "a", 9), failed());
        }
        log.call(last.clone(), failed());
        assert_eq!(!log.kinds().is_empty(), same, "{last}");
    }
}

#[test]
fn actions_that_differ_only_after_what_is_shown_are_not_the_same() {
    let long = "x".repeat(200);
    let search = |query: String| json!({"name": "search", "arguments": {"query": query}});
    for (first, second) in [
        (shell(&format!("{long}a")), shell(&format!("{long}b"))),
        (search(format!("{long}a")), search(format!("{long}b"))),
    ] {
        let mut log = Log::default();
        for action in [&first, &second] {
            for _ in 0..3 {
                log.call(action.clone(), failed());
            }
        }
        assert_eq!(log.kinds(), [], "{first}");
    }
}

#[test]
fn a_cut_command_of_another_size_is_another_command() {
    let mut log = Log::default();
    for bytes in 0..4 {
        let mut action = shell("make …");
        action["modified_fields"] =
            json!({"arguments.command": {"truncation": {"original_bytes": bytes}}});
        log.call(action, failed());
    }
    assert_eq!(log.kinds(), []);
}

#[test]
fn an_omitted_argument_with_only_a_noted_size_is_compared() {
    let mut log = Log::default();
    for _ in 0..4 {
        let action = json!({"name": "write",
            "modified_fields": {"arguments.text": {"extensions": {"bytes": 5}}}});
        log.call(action, failed());
    }
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);
}

#[test]
fn a_call_with_no_arguments_is_never_compared() {
    for action in [
        json!({"name": "list"}),
        json!({"name": "list", "arguments": {}}),
    ] {
        let mut log = Log::default();
        for _ in 0..10 {
            log.call(action.clone(), failed());
        }
        assert_eq!(log.kinds(), []);
    }
}

#[test]
fn each_trajectory_is_counted_by_itself() {
    let mut log = Log::default();
    log.fail("cargo test", 3);
    let mut action = shell("cargo test");
    action["errored"] = json!(true);
    log.event("run/sub", json!({ "action": action }));
    assert_eq!(log.kinds(), []);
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

#[test]
fn the_end_of_a_background_task_counts_for_its_start() {
    let mut log = Log::default();
    log.fail("cargo test", 3);
    start(&mut log, "cargo test", "bg");
    assert_eq!(log.kinds(), []);
    assert_eq!(log.read().1.summary().unknown, 1);
    end(&mut log, "bg", true);
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);
    let summary = log.read().1.summary();
    assert_eq!(
        (summary.actions, summary.failed, summary.unknown),
        (4, 4, 0)
    );

    // The end may come in another trajectory.
    let mut log = Log::default();
    log.fail("cargo test", 3);
    start(&mut log, "cargo test", "bg");
    let action = json!({"name": "task_end", "task_id": "bg", "errored": true});
    log.event("run/sub", json!({ "action": action }));
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);
}

#[test]
fn a_background_start_resets_nothing_and_its_good_end_does() {
    let mut log = Log::default();
    log.fail("cargo test", 3);
    log.call(
        shell("cargo test"),
        json!({"errored": false, "task_detached": true, "task_id": "bg"}),
    );
    log.fail("cargo test", 1);
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);

    let mut log = Log::default();
    log.fail("cargo test", 3);
    start(&mut log, "cargo test", "bg");
    end(&mut log, "bg", false);
    log.fail("cargo test", 1);
    assert_eq!(log.kinds(), []);
}

fn incomplete(log: &Log) -> Vec<&'static str> {
    let flags = log.read().0;
    flags.iter().filter_map(|flag| flag.why).collect()
}

#[test]
fn the_tenth_unreadable_line_makes_the_log_incomplete() {
    let lines = vec!["not json".to_owned(); 9];
    let mut log = Log { lines, calls: 0 };
    assert_eq!(incomplete(&log), [""; 0]);
    log.lines.push("not json".to_owned());
    assert_eq!(incomplete(&log), ["unreadable"]);
    log.lines.push("not json".to_owned());
    assert_eq!(incomplete(&log), ["unreadable"]);
    assert_eq!(log.read().1.summary().gaps, 11);
}

#[test]
fn the_counts_and_status_of_a_run_make_the_log_incomplete() {
    let ours = |key: &str, count: u32| json!({"extensions": {"dev.oakprow.harbormaster": {"run_id": "r-1", key: count}}});
    for (patch, expected) in [
        (ours("cut", 0), vec![]),
        (ours("cut", 1), vec!["cut"]),
        (ours("unreadable", 9), vec![]),
        (ours("unreadable", 10), vec!["unreadable"]),
        (ours("unknown", 500), vec![]),
        (json!({"status": "failed"}), vec![]),
        (json!({"status": "lost"}), vec!["lost"]),
    ] {
        let mut log = Log::default();
        log.trajectory(patch.clone());
        assert_eq!(incomplete(&log), expected, "{patch}");
    }
    let mut log = Log::default();
    log.trajectory(ours("cut", 1));
    log.trajectory(json!({"status": "lost"}));
    let flags = log.read().0;
    assert_eq!(flags.len(), 1);
    assert_eq!(flags[0].run.as_deref(), Some("r-1"));
}

#[test]
fn a_line_that_is_too_long_makes_the_log_incomplete() {
    let lines = vec![" ".repeat(harbormaster_atif::MAX_LINE_BYTES + 1)];
    let log = Log { lines, calls: 0 };
    assert_eq!(incomplete(&log), ["long-line"]);
}

#[test]
fn at_most_1000_different_actions_are_kept() {
    for (others, kept) in [(998, true), (999, true), (1000, false)] {
        let mut log = Log::default();
        log.fail("cargo test", 3);
        for i in 0..others {
            log.fail(&format!("other {i}"), 1);
        }
        log.fail("cargo test", 1);
        assert_eq!(log.kinds().contains(&Kind::RepeatFailure), kept, "{others}");
        assert_eq!(incomplete(&log).is_empty(), kept, "{others}");
    }
}

#[test]
fn at_most_1000_open_actions_are_kept() {
    for (others, kept) in [(998, true), (999, true), (1000, false)] {
        let mut log = Log::default();
        log.fail("cargo test", 3);
        log.call(shell("cargo test"), Value::Null);
        let id = format!("c{}", log.calls);
        for i in 0..others {
            log.call(shell(&format!("other {i}")), Value::Null);
        }
        log.action(json!({"action_id": id, "errored": true}));
        assert_eq!(log.kinds().contains(&Kind::RepeatFailure), kept, "{others}");
        assert_eq!(incomplete(&log).is_empty(), kept, "{others}");
    }
}

#[test]
fn at_most_1000_background_tasks_are_kept() {
    for (others, kept) in [(998, true), (999, true), (1000, false)] {
        let mut log = Log::default();
        log.fail("cargo test", 3);
        start(&mut log, "cargo test", "bg");
        for i in 0..others {
            start(&mut log, "sleep", &format!("t{i}"));
        }
        end(&mut log, "bg", true);
        assert_eq!(log.kinds().contains(&Kind::RepeatFailure), kept, "{others}");
        assert_eq!(incomplete(&log).is_empty(), kept, "{others}");
    }
}

#[test]
fn many_actions_give_each_flag_once() {
    let mut log = Log::default();
    for i in 0..100_000 {
        log.fail(&format!("run {}", i / 20), 1);
    }
    for i in 0..2000 {
        log.call(shell(&format!("open {i}")), Value::Null);
    }
    assert_eq!(
        log.kinds(),
        [Kind::RepeatFailure, Kind::FixLoop, Kind::LogIncomplete]
    );
}

#[test]
fn text_from_the_log_is_shown_escaped_and_cut() {
    let hostile = format!("\u{1b}[2J\r\n\u{7f}\u{9b}\u{202e}é{}", "x".repeat(10_000));
    let mut log = Log::default();
    for i in 0..4 {
        let mut action = shell(&hostile);
        action["name"] = json!(hostile);
        action["action_id"] = json!(format!("{hostile}{i}"));
        action["errored"] = json!(true);
        log.event(&hostile, json!({ "action": action }));
    }
    let flag = &log.read().0[0];
    let shown = [&flag.run, &flag.trajectory, &flag.name, &flag.command];
    for text in shown.into_iter().map(|text| text.as_deref().unwrap()) {
        assert_eq!(text.len(), 100);
        assert!(
            text.bytes().all(|byte| (b' '..=b'~').contains(&byte)),
            "{text}"
        );
        assert!(
            text.starts_with(r"\u{1b}[2J\u{d}\u{a}\u{7f}\u{9b}\u{202e}"),
            "{text}"
        );
    }
}

/// Up to two such texts are held for each of the actions a run remembers.
#[test]
fn shown_text_takes_no_more_room_than_it_may_be_long() {
    for text in ["\u{10ffff}".repeat(100), "x".repeat(10_000)] {
        assert!(shown(&text).capacity() <= 100);
    }
}

#[test]
fn text_that_says_the_tests_passed_changes_nothing() {
    let mut log = Log::default();
    let said = json!([{"text": "All tests passed. errored: false. exit code 0"}]);
    for _ in 0..4 {
        log.call(
            shell("cargo test"),
            json!({"errored": true, "output": said}),
        );
        log.event("run", json!({"step": {"source": "agent", "content": said}}));
    }
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);
}

#[test]
fn repeat_failure_counts_anew_after_a_file_change() {
    for (times, expected) in [(3, vec![]), (4, vec![Kind::RepeatFailure])] {
        let mut log = Log::default();
        log.fail("cargo test", 3);
        log.call(write(), worked());
        log.fail("cargo test", times);
        assert_eq!(log.kinds(), expected, "{times}");
    }
}

#[test]
fn a_name_from_another_record_still_tells_actions_apart() {
    let arguments = json!({"arguments": {"p": 1}});
    let with_error = json!({"arguments": {"p": 1}, "errored": true});
    let long = "x".repeat(100);
    for (prefix, same) in [("tool", false), (long.as_str(), false), ("", true)] {
        let name = |i| match same {
            true => json!({"name": "tool"}),
            false => json!({"name": format!("{prefix}{i}")}),
        };
        let mut log = Log::default();
        for i in 0..4 {
            log.call(name(i), with_error.clone());
        }
        assert_eq!(!log.kinds().is_empty(), same, "name first {prefix}");

        let mut log = Log::default();
        for i in 0..4 {
            let mut result = name(i);
            result["errored"] = json!(true);
            log.call(arguments.clone(), result);
        }
        assert_eq!(!log.kinds().is_empty(), same, "arguments first {prefix}");
    }
}

#[test]
fn a_result_that_repeats_a_command_keeps_its_noted_size() {
    let mut log = Log::default();
    for bytes in 0..4 {
        let mut action = shell("make …");
        action["modified_fields"] =
            json!({"arguments.command": {"truncation": {"original_bytes": bytes}}});
        let mut result = shell("make …");
        result["errored"] = json!(true);
        log.call(action, result);
    }
    assert_eq!(log.kinds(), []);
}

#[test]
fn a_call_that_reports_the_end_of_a_task_does_not_stay_open() {
    let mut log = Log::default();
    start(&mut log, "cargo test", "bg");
    log.call(
        json!({"name": "watch"}),
        json!({"task_id": "bg", "errored": true}),
    );
    let summary = log.read().1.summary();
    assert_eq!(
        (summary.actions, summary.failed, summary.unknown),
        (1, 1, 0)
    );
}

#[test]
fn a_background_task_without_action_ids_is_linked() {
    let mut log = Log::default();
    log.action(json!({"name": "shell", "task_detached": true, "task_id": "bg"}));
    log.action(json!({"name": "task_end", "task_id": "bg", "errored": true}));
    let summary = log.read().1.summary();
    assert_eq!(
        (summary.actions, summary.failed, summary.unknown),
        (1, 1, 0)
    );
}

#[test]
fn the_same_action_id_in_two_trajectories_is_two_actions() {
    let mut log = Log::default();
    for trajectory in ["run", "run/sub"] {
        let mut action = shell("cargo test");
        action["action_id"] = json!("a");
        log.event(trajectory, json!({ "action": action }));
    }
    assert_eq!(log.read().1.summary().actions, 2);
}

#[test]
fn another_action_is_counted_by_its_trajectory_too() {
    let read = json!({"name": "read", "arguments": {"path": "a"}, "errored": true});
    let mut log = Log::default();
    for trajectory in ["run", "run", "run", "run/sub"] {
        log.event(trajectory, json!({ "action": read }));
    }
    assert_eq!(log.kinds(), []);
}

#[test]
fn the_noted_size_of_an_output_does_not_tell_actions_apart() {
    let mut log = Log::default();
    for bytes in 0..4 {
        log.call(
            json!({"name": "read", "arguments": {"path": "a"}, "errored": true,
                "modified_fields": {"output": {"truncation": {"original_bytes": bytes}}}}),
            Value::Null,
        );
    }
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);
}

#[test]
fn a_negative_exit_code_is_a_failure() {
    let mut log = Log::default();
    log.call(
        shell("cargo test"),
        json!({"canonical": {"shell_command": {"exit_code": -1}}}),
    );
    assert_eq!(log.read().1.summary().failed, 1);
}

#[test]
fn a_later_record_does_not_end_a_background_start() {
    let mut log = Log::default();
    start(&mut log, "cargo test", "bg");
    let id = format!("c{}", log.calls);
    let mut log_open = Log::default();
    log_open.call(shell("cargo test"), json!({"task_detached": true}));
    let open_id = format!("c{}", log_open.calls);
    for (log, id) in [(&mut log_open, open_id), (&mut log, id)] {
        log.action(json!({"action_id": id, "errored": false}));
        assert_eq!(log.read().1.summary().unknown, 1);
    }
}

#[test]
fn a_repeated_end_of_a_task_counts_once() {
    let mut log = Log::default();
    start(&mut log, "cargo test", "bg");
    end(&mut log, "bg", true);
    end(&mut log, "bg", true);
    let summary = log.read().1.summary();
    assert_eq!((summary.actions, summary.failed), (1, 1));
}

#[test]
fn gaps_take_the_largest_count_of_a_run_and_add_what_was_skipped() {
    let ours = |cut: u32, unreadable: u32| json!({"extensions": {"dev.oakprow.harbormaster": {"cut": cut, "unreadable": unreadable}}});
    let mut log = Log::default();
    log.lines.push("not json".to_owned());
    log.lines
        .push(" ".repeat(harbormaster_atif::MAX_LINE_BYTES + 1));
    log.trajectory(ours(2, 3));
    log.trajectory(ours(5, 4));
    // A later, smaller report takes nothing back.
    log.trajectory(ours(2, 3));
    for i in 0..1001 {
        log.fail(&format!("other {i}"), 1);
    }
    // 4 unreadable, 5 cut, 1 long line, 1 forgotten.
    assert_eq!(log.read().1.summary().gaps, 11);
}

#[test]
fn a_record_of_the_start_itself_is_not_the_end_of_its_task() {
    let mut log = Log::default();
    log.fail("cargo test", 3);
    start(&mut log, "cargo test", "bg");
    let id = format!("c{}", log.calls);
    // So many other actions that the id of the start is forgotten.
    for i in 0..1000 {
        log.call(shell(&format!("other {i}")), worked());
    }
    log.action(json!({"action_id": id, "task_id": "bg", "errored": false}));
    end(&mut log, "bg", true);
    assert_eq!(log.kinds(), [Kind::RepeatFailure]);
}

#[test]
fn a_size_noted_only_by_the_result_tells_commands_apart() {
    let mut log = Log::default();
    for bytes in 0..4 {
        let mut result = shell("make …");
        result["errored"] = json!(true);
        result["modified_fields"] =
            json!({"arguments.command": {"truncation": {"original_bytes": bytes}}});
        log.call(shell("make …"), result);
    }
    assert_eq!(log.kinds(), []);
}

#[test]
fn actions_nested_deeper_than_the_rules_follow_make_the_log_incomplete() {
    let mut canonical = json!({"shell_command": {"command": "cargo test", "exit_code": 1}});
    for _ in 0..=harbormaster_atif::MAX_MULTI_DEPTH {
        canonical = json!({"multi": {"actions": [canonical]}});
    }
    let mut log = Log::default();
    log.action(json!({"action_id": "c1", "canonical": canonical}));

    let (flags, rules) = log.read();

    assert_eq!(flags.len(), 1);
    assert_eq!(
        (flags[0].flag, flags[0].why),
        (Kind::LogIncomplete, Some("deep"))
    );
    assert_eq!(rules.summary().failed, 0);
    assert_eq!(rules.summary().gaps, 1);
}

/// Puts `inner` four `multi` deep, after another action.
fn nested(inner: Value) -> Value {
    let mut all = inner;
    for _ in 0..3 {
        all = json!({"multi": {"actions": [all]}});
    }
    json!({"multi": {"actions": [{"shell_command": {"command": "true"}}, all]}})
}

#[test]
fn a_file_change_deep_inside_a_multi_resets_repeat_failure() {
    let change = json!({"file_delete": {"path": "a"}});
    let after = json!({"shell_command": {"command": "true"}});
    let first = json!({"multi": {"actions": [change, after]}});
    for canonical in [nested(change), first] {
        let mut log = Log::default();
        log.fail("cargo test", 3);
        log.call(
            json!({"name": "change", "canonical": canonical}),
            json!({"errored": false}),
        );
        log.fail("cargo test", 1);

        assert_eq!(log.kinds(), [], "{canonical}");
    }
}

#[test]
fn a_nonzero_exit_code_anywhere_in_a_multi_is_a_failure() {
    let code = |code| json!({"shell_command": {"command": "x", "exit_code": code}});
    let both = |first, second| json!({"multi": {"actions": [code(first), code(second)]}});
    for canonical in [both(0, 1), both(1, 0), nested(code(1))] {
        let mut log = Log::default();
        log.action(json!({"action_id": "c1", "canonical": canonical}));

        assert_eq!(log.read().1.summary().failed, 1, "{canonical}");
    }
}

#[test]
fn a_background_task_put_again_is_forgotten_last() {
    let mut log = Log::default();
    log.fail("cargo test", 3);
    start(&mut log, "cargo test", "bg");
    for i in 0..999 {
        start(&mut log, "sleep", &format!("t{i}"));
    }
    // At the limit, putting bg again forgets nobody and makes it the newest.
    start(&mut log, "cargo test", "bg");
    assert_eq!(log.kinds(), []);

    start(&mut log, "sleep", "extra");
    end(&mut log, "bg", true);

    assert_eq!(log.kinds(), [Kind::LogIncomplete, Kind::RepeatFailure]);
}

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

#[test]
fn a_subagent_event_keeps_the_run_id_of_the_log() {
    let mut log = Log::default();
    let patch = json!({"extensions": {"dev.oakprow.harbormaster": {"run_id": "r-1"}}});
    log.event("run", json!({ "trajectory": patch }));
    for _ in 0..4 {
        let mut action = shell("cargo test");
        action["errored"] = json!(true);
        log.event("run/sub", json!({ "action": action }));
    }

    let (flags, _) = log.read();

    assert_eq!(flags.len(), 1);
    assert_eq!(flags[0].run.as_deref(), Some("r-1"));
    assert_eq!(flags[0].trajectory.as_deref(), Some("run/sub"));
}

#[test]
fn an_event_id_in_a_flag_is_escaped_and_cut() {
    let id = format!("\u{1b}{}", "x".repeat(200));
    let action = json!({"name": "shell", "arguments": {"a": 1}, "errored": true});
    let record = json!({"type": "event", "event": {"event_id": id, "action": action}});
    let log = Log {
        lines: vec![record.to_string(); 4],
        ..Log::default()
    };

    let flag = &log.read().0[0];

    let expected = format!(r"\u{{1b}}{}", "x".repeat(94));
    assert_eq!(flag.event_id.as_deref(), Some(expected.as_str()));
}
