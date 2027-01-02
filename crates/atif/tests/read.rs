use std::io::{self, Read};

use harbormaster_atif::{
    Action, Entry, Event, Line, Lines, MAX_LINE_BYTES, MAX_LINE_VALUES, ReadError, Reader,
};
use serde_json::json;

const GOOD: &str = include_str!("data/good.atif-e.jsonl");
const FAILURES: &str = include_str!("data/failures.atif-e.jsonl");
const BACKGROUND: &str = include_str!("data/background.atif-e.jsonl");
const SUBAGENT: &str = include_str!("data/subagent.atif-e.jsonl");
const FILE_CHANGE: &str = include_str!("data/file-change.atif-e.jsonl");
const SAMPLES: [&str; 5] = [GOOD, FAILURES, BACKGROUND, SUBAGENT, FILE_CHANGE];
const META: &str =
    r#"{"type":"meta","meta":{"schema_version":"ATIF-v2.0","document_type":"events"}}"#;

fn entries(log: &[u8]) -> Result<Vec<Entry>, ReadError> {
    let mut reader = Reader::new(log);
    let mut entries = Vec::new();
    while let Some(entry) = reader.next_entry()? {
        entries.push(entry);
    }
    Ok(entries)
}

fn events(log: &str) -> Vec<(String, Event)> {
    let event = |entry| match entry {
        Entry::Event {
            trajectory_id,
            event,
        } => (trajectory_id.unwrap_or_default(), *event),
        other => panic!("not an event: {other:?}"),
    };
    entries(log.as_bytes())
        .unwrap()
        .into_iter()
        .map(event)
        .collect()
}

fn actions(log: &str) -> Vec<Action> {
    events(log)
        .into_iter()
        .filter_map(|(_, e)| e.action)
        .collect()
}

fn one_action(fields: &str) -> Action {
    let log = format!("{META}\n{{\"type\":\"event\",\"event\":{{\"action\":{{{fields}}}}}}}\n");
    actions(&log).remove(0)
}

#[test]
fn a_good_run() {
    let events = events(GOOD);
    let (run, begin) = &events[0];
    assert_eq!(run, "fix-1798621200");
    assert_eq!(begin.event_id.as_deref(), Some("begin"));
    assert_eq!(begin.timestamp.as_deref(), Some("2026-12-30T09:00:01.000Z"));
    let start = begin.trajectory.as_ref().unwrap();
    let agent = start.agent.as_ref().unwrap();
    assert_eq!(agent.name.as_deref(), Some("example-agent"));
    assert_eq!(agent.version.as_deref(), Some("1.0.0"));
    let model = agent.model.as_ref().unwrap();
    assert_eq!(model.name.as_deref(), Some("example-model-1"));
    assert_eq!(start.environments[0].cwd.as_deref(), Some("/work/app"));

    let (_, said) = &events[1];
    assert_eq!(said.response_id.as_deref(), Some("msg-1"));
    let step = said.step.as_ref().unwrap();
    assert_eq!(step.source.as_deref(), Some("agent"));
    assert!(
        step.content[0]
            .text
            .as_deref()
            .unwrap()
            .starts_with("I will")
    );

    let actions = actions(GOOD);
    assert_eq!(actions[1].errored, Some(false));
    assert_eq!(actions[1].output[0].text.as_deref(), Some(""));
    assert!(actions[1].output[0].modified_fields.contains_key("text"));
    assert!(
        actions[2]
            .modified_fields
            .contains_key("arguments.new_string")
    );
    let write = actions[2].canonical.as_ref().unwrap().file_write.as_ref();
    assert_eq!(write.unwrap().path.as_deref(), Some("/work/app/src/lib.rs"));
    let shell = actions[4]
        .canonical
        .as_ref()
        .unwrap()
        .shell_command
        .as_ref();
    assert_eq!(shell.unwrap().command.as_deref(), Some("cargo test"));
    assert_eq!(
        actions[4].arguments.as_ref().unwrap()["command"],
        "cargo test"
    );
    let mcp = actions[6].canonical.as_ref().unwrap().mcp.as_ref().unwrap();
    assert_eq!(mcp.server_name.as_deref(), Some("board"));
    assert_eq!(mcp.tool_name.as_deref(), Some("list_tasks"));

    let end = events.last().unwrap().1.trajectory.as_ref().unwrap();
    assert_eq!(end.status.as_deref(), Some("completed"));
    let metrics = end.final_metrics.as_ref().unwrap();
    assert_eq!(metrics.total_input_tokens, Some(5200));
    assert_eq!(metrics.total_output_tokens, Some(340));
    assert_eq!(metrics.total_cache_read_tokens, Some(4000));
    assert_eq!(metrics.total_cache_write_tokens, Some(800));
    assert_eq!(
        end.extensions["dev.oakprow.harbormaster"]["task"],
        "add-sum"
    );
}

/// A run id ends with the run's start in Unix seconds: 2026-12-30T09:00:00Z.
#[test]
fn a_sample_run_id_holds_the_start_time_of_its_run() {
    for log in SAMPLES {
        assert!(log.contains(r#""create_time":"2026-12-30T09:00:00.000Z""#));
        for (trajectory_id, _) in events(log) {
            let run = trajectory_id.split('/').next().unwrap();
            assert_eq!(run, "fix-1798621200");
        }
        assert_eq!(
            log.matches(r#""run_id":"fix-"#).count(),
            log.matches(r#""run_id":"fix-1798621200""#).count()
        );
    }
}

#[test]
fn failures() {
    let actions = actions(FAILURES);
    let failed: Vec<_> = actions.iter().filter(|a| a.errored == Some(true)).collect();
    assert_eq!(failed.len(), 4);
    let exit = failed[0].canonical.as_ref().unwrap().shell_command.as_ref();
    assert_eq!(exit.unwrap().exit_code, Some(101));
    let error = failed[1].error.as_ref().unwrap();
    assert_eq!(error.code.as_deref(), Some("timeout"));
    assert!(error.message.is_some());
}

#[test]
fn a_background_test_that_fails_later() {
    let actions = actions(BACKGROUND);
    let (start, end) = (&actions[1], &actions[2]);
    assert_eq!(start.task_detached, Some(true));
    assert_eq!(start.errored, None, "a missing mark stays missing");
    assert_eq!(end.name.as_deref(), Some("task_end"));
    assert_eq!(start.task_id.as_deref(), Some("bg-1"));
    assert_eq!(end.task_id, start.task_id);
    assert_eq!(end.errored, Some(true));
}

#[test]
fn a_subagent() {
    let events = events(SUBAGENT);
    let (child, first) = &events[2];
    assert_eq!(child, "fix-1798621200/agent-1");
    let patch = first.trajectory.as_ref().unwrap();
    assert_eq!(
        patch.parent_trajectory_id.as_deref(),
        Some("fix-1798621200")
    );
    assert_eq!(patch.parent_action_id.as_deref(), Some("call-1"));
    assert_eq!(patch.parent_reason.as_deref(), Some("subagent"));
}

#[test]
fn a_change_of_several_files() {
    let actions = actions(FILE_CHANGE);
    let multi = actions[0]
        .canonical
        .as_ref()
        .unwrap()
        .multi
        .as_ref()
        .unwrap();
    let [write, moved, deleted] = multi.actions.as_slice() else {
        panic!("three changes: {multi:?}");
    };
    assert!(write.file_write.is_some());
    let moved = moved.file_move.as_ref().unwrap();
    assert_eq!(moved.source.as_deref(), Some("/work/app/src/old.rs"));
    assert_eq!(moved.destination.as_deref(), Some("/work/app/src/new.rs"));
    let deleted = deleted.file_delete.as_ref().unwrap();
    assert_eq!(deleted.path.as_deref(), Some("/work/app/src/dead.rs"));
}

#[test]
fn actions_declared_in_a_step_are_read() {
    let log = format!(
        "{META}\n{}\n",
        r#"{"type":"event","event":{"step":{"source":"agent","actions":[{"action_id":"a"}]}}}"#
    );
    let step = events(&log).remove(0).1.step.unwrap();
    assert_eq!(step.actions[0].action_id.as_deref(), Some("a"));
}

#[test]
fn which_documents_are_read() {
    let with = |version: &str, kind: &str| {
        let meta = format!(
            r#"{{"type":"meta","meta":{{"schema_version":"{version}","document_type":"{kind}"}}}}"#
        );
        entries(format!("{meta}\n").as_bytes())
    };
    for version in ["ATIF-v2.0", "ATIF-v2.7", "ATIF-v2.10"] {
        assert!(with(version, "events").is_ok(), "{version}");
    }
    for version in [
        "ATIF-v1.8",
        "ATIF-v3.0",
        "ATIF-v2",
        "ATIF-v2.",
        "ATIF-v20.1",
        "ATIF-v2.x",
        "ATIF-v2.0x",
        "ATIF-v2.1-2",
    ] {
        let error = with(version, "events").unwrap_err();
        assert!(matches!(error, ReadError::NotAtif(_)), "{version}");
        assert!(error.to_string().contains(version), "{error}");
    }
    assert!(with("ATIF-v2.0", "trajectories").is_err());
}

#[test]
fn line_1_must_be_the_meta_record() {
    for first in [
        r#"{"type":"event","event":{}}"#,
        r#"{"type":"later"}"#,
        r#"{"type":"meta"}"#,
        "plain text",
    ] {
        let log = format!("{first}\n{META}\n");
        let mut reader = Reader::new(log.as_bytes());
        assert!(reader.next_entry().is_err(), "{first}");
        assert!(reader.next_entry().is_err(), "it stays refused: {first}");
        assert!(reader.meta().is_none());
    }
    let mut empty = Reader::new(&b""[..]);
    assert!(empty.next_entry().unwrap().is_none() && empty.meta().is_none());
}

#[test]
fn a_meta_record_may_repeat_if_it_still_fits() {
    assert!(
        entries(format!("{META}\n\n \t\r\n{META}\n").as_bytes())
            .unwrap()
            .is_empty()
    );
    let other = META.replace("v2.0", "v3.0");
    assert!(entries(format!("{META}\n{other}\n").as_bytes()).is_err());
}

#[test]
fn a_refusal_shows_no_control_characters_and_little_text() {
    let meta = format!(
        r#"{{"type":"meta","meta":{{"schema_version":"\u001b[2J{}"}}}}"#,
        "x".repeat(1000)
    );
    let error = entries(format!("{meta}\n").as_bytes())
        .unwrap_err()
        .to_string();
    assert!(!error.contains('\u{1b}') && error.len() < 200, "{error}");

    let kind = format!("\u{1b}[2J\u{202e}{}", "x".repeat(1000));
    let meta = json!({"type": "meta", "meta":
        {"schema_version": "ATIF-v2.0", "document_type": kind}});
    let error = entries(format!("{meta}\n").as_bytes())
        .unwrap_err()
        .to_string();
    assert!(error.chars().all(|c| (' '..='~').contains(&c)), "{error:?}");
    assert!(error.len() < 200, "{error}");
}

#[test]
fn unknown_fields_and_record_types_are_skipped() {
    let log = format!(
        "{META}\n{}\n{}\n{}\n",
        r#"{"type":"extension","extension":{"namespace":"x.y","data":{}}}"#,
        r#"{"type":"later","later":{}}"#,
        r#"{"type":"event","more":1,"event":{"event_id":"e","more":[1],"action":{"more":{}}}}"#
    );
    let events = events(&log);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1.action, Some(Action::default()));
}

#[test]
fn lines_that_are_no_record_are_reported() {
    for line in [
        "plain text",
        "[1]",
        "{}",
        r#"{"type":5}"#,
        r#"{"type":"event"}"#,
        r#"{"type":"event","event":[]}"#,
    ] {
        let log = format!("{META}\n{line}\n");
        let at = META.len() as u64 + 1;
        assert_eq!(
            entries(log.as_bytes()).unwrap(),
            [Entry::Unreadable { at }],
            "{line}"
        );
    }
}

#[test]
fn a_field_of_the_wrong_type_counts_as_missing() {
    let action = one_action(concat!(
        r#""action_id":7,"name":["x"],"arguments":[1],"errored":"true","error":[],"#,
        r#""task_detached":1,"canonical":["x"],"output":{"text":"x"},"modified_fields":3"#
    ));
    assert_eq!(action, Action::default());
    let action = one_action(r#""output":["x",["y"],{"text":5},{"text":"z"}]"#);
    let texts: Vec<_> = action.output.iter().map(|p| p.text.as_deref()).collect();
    assert_eq!(texts, [None, Some("z")]);
    let action = one_action(r#""canonical":{"shell_command":[],"multi":{"actions":1}}"#);
    let canonical = action.canonical.unwrap();
    assert!(canonical.shell_command.is_none());
    assert!(canonical.multi.unwrap().actions.is_empty());
}

#[test]
fn whole_numbers_may_be_text() {
    let code = |value: &str| {
        let action = one_action(&format!(
            r#""canonical":{{"shell_command":{{"exit_code":{value}}}}}"#
        ));
        action.canonical.unwrap().shell_command.unwrap().exit_code
    };
    assert_eq!(code(r#""2""#), Some(2));
    assert_eq!(code(r#""-1""#), Some(-1));
    assert_eq!(code("0"), Some(0));
    for wrong in [
        r#""2.5""#,
        "2.5",
        r#"" 2""#,
        r#""""#,
        "true",
        r#""99999999999999999999""#,
    ] {
        assert_eq!(code(wrong), None, "{wrong}");
    }
}

#[test]
fn an_action_keeps_our_own_fields() {
    let action = one_action(r#""extensions":{"dev.oakprow.harbormaster":{"bytes":7}}"#);
    assert_eq!(action.extensions["dev.oakprow.harbormaster"]["bytes"], 7);
}

#[test]
fn an_event_keeps_our_own_fields() {
    let log = format!(
        "{META}\n{}\n",
        r#"{"type":"event","event":{"extensions":{"dev.oakprow.harbormaster":{"bytes":7}}}}"#
    );
    let event = events(&log).remove(0).1;
    assert_eq!(event.extensions["dev.oakprow.harbormaster"]["bytes"], 7);
}

#[test]
fn a_trajectory_may_name_the_parent_event() {
    let log = format!(
        "{META}\n{}\n",
        r#"{"type":"event","event":{"trajectory":{"parent_event_id":"b7"}}}"#
    );
    let trajectory = events(&log).remove(0).1.trajectory.unwrap();
    assert_eq!(trajectory.parent_event_id.as_deref(), Some("b7"));
}

#[test]
fn token_totals_may_be_text() {
    let log = format!(
        "{META}\n{}\n",
        r#"{"type":"event","event":{"trajectory":{"final_metrics":{"total_input_tokens":"1","total_output_tokens":"2","total_cache_read_tokens":"3","total_cache_write_tokens":"4"}}}}"#
    );
    let trajectory = events(&log).remove(0).1.trajectory.unwrap();
    let totals = trajectory.final_metrics.unwrap();
    assert_eq!(
        [
            totals.total_input_tokens,
            totals.total_output_tokens,
            totals.total_cache_read_tokens,
            totals.total_cache_write_tokens,
        ],
        [Some(1), Some(2), Some(3), Some(4)]
    );
}

#[test]
fn a_log_cut_at_any_byte_gives_only_whole_records() {
    for log in SAMPLES {
        let full = entries(log.as_bytes()).unwrap();
        for cut in 0..=log.len() {
            let part = &log.as_bytes()[..cut];
            let whole = part
                .iter()
                .filter(|&&b| b == b'\n')
                .count()
                .saturating_sub(1);
            assert_eq!(entries(part).unwrap(), full[..whole], "cut at {cut}");
        }
    }
}

/// Gives one piece for each read, and an end of file after each piece.
struct Growing<'a> {
    pieces: std::slice::Chunks<'a, u8>,
    end: bool,
}

impl Read for Growing<'_> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.end = !self.end;
        match self.end.then(|| self.pieces.next()).flatten() {
            Some(piece) => piece.to_vec().as_slice().read(into),
            None => Ok(0),
        }
    }
}

#[test]
fn a_log_that_grows_is_read_to_the_same_records() {
    for size in [1, 7, 100] {
        let mut reader = Reader::new(Growing {
            pieces: SUBAGENT.as_bytes().chunks(size),
            end: false,
        });
        let mut got = Vec::new();
        for _ in 0..SUBAGENT.len() * 2 {
            got.extend(reader.next_entry().unwrap());
        }
        assert_eq!(
            got,
            entries(SUBAGENT.as_bytes()).unwrap(),
            "pieces of {size}"
        );
    }
}

fn lines(input: impl Read, limit: usize) -> Vec<(u64, Option<Vec<u8>>)> {
    let mut lines = Lines::new(input, limit);
    let mut got = Vec::new();
    while let Some(line) = lines.next_line().unwrap() {
        got.push(match line {
            Line::Whole { at, bytes } => (at, Some(bytes.to_vec())),
            Line::TooLong { at } => (at, None),
        });
    }
    got
}

#[test]
fn lines_around_the_limit() {
    let got = lines(&b"abc\nabcd\nabcde\n\nz\nrest"[..], 4);
    let whole = |at, text: &str| (at, Some(text.as_bytes().to_vec()));
    assert_eq!(
        got,
        [
            whole(0, "abc"),
            whole(4, "abcd"),
            (9, None),
            whole(15, ""),
            whole(16, "z"),
        ]
    );
}

#[test]
fn a_very_long_line_is_skipped() {
    let long = io::repeat(b'a').take(8 << 20);
    let got = lines(long.chain(&b"\nb\n"[..]), 10);
    assert_eq!(got, [(0, None), ((8 << 20) + 1, Some(b"b".to_vec()))]);
    assert!(
        lines(io::repeat(b'a').take(100), 10).is_empty(),
        "not ended yet"
    );
}

/// Is interrupted before each read that gives bytes.
struct Interrupted<'a> {
    left: &'a [u8],
    now: bool,
}

impl Read for Interrupted<'_> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.now = !self.now;
        if self.now {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.left.read(into)
    }
}

#[test]
fn an_interrupted_read_is_tried_again() {
    let input = Interrupted {
        left: b"a\n",
        now: false,
    };
    assert_eq!(lines(input, 4), [(0, Some(b"a".to_vec()))]);
}

#[test]
fn a_log_line_may_have_16_mib() {
    assert_eq!(MAX_LINE_BYTES, 16 * 1024 * 1024);
    let line = |length: usize| {
        let empty = r#"{"type":"event","event":{"event_id":""}}"#;
        let id = "x".repeat(length - empty.len());
        format!(
            "{META}\n{}\n",
            empty.replace(r#""""#, &format!(r#""{id}""#))
        )
    };
    let at = META.len() as u64 + 1;
    let whole = entries(line(MAX_LINE_BYTES).as_bytes()).unwrap();
    assert!(matches!(whole[..], [Entry::Event { .. }]));
    let long = entries(line(MAX_LINE_BYTES + 1).as_bytes()).unwrap();
    assert_eq!(long, [Entry::TooLong { at }]);
}

#[test]
fn deep_nesting_and_random_bytes_do_not_panic() {
    let deep = format!("{META}\n{}\n", "[".repeat(1_000_000));
    assert!(matches!(
        entries(deep.as_bytes()).unwrap()[..],
        [Entry::Unreadable { .. }]
    ));
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize
    };
    for _ in 0..200 {
        let noise: Vec<u8> = (0..random() % 2000).map(|_| random() as u8).collect();
        let _ = entries(&noise);
        let mut log = GOOD.as_bytes().to_vec();
        for _ in 0..1 + random() % 20 {
            let at = random() % log.len();
            log[at] = b"{}[]\",:\n0x"[random() % 10];
        }
        let _ = entries(&log);
    }
}

/// An event line with this many values: a list of zeros in an unknown field.
fn line_of_values(values: usize) -> String {
    // The record, its type, the event, the list and its items.
    let zeros = vec!["0"; values - 4].join(",");
    format!("{{\"type\":\"event\",\"event\":{{\"x\":[{zeros}]}}}}")
}

#[test]
fn a_log_line_may_have_100_000_values() {
    assert_eq!(MAX_LINE_VALUES, 100_000);
}

#[test]
fn a_line_with_too_many_values_is_not_parsed() {
    for (values, read) in [
        (MAX_LINE_VALUES - 1, true),
        (MAX_LINE_VALUES, true),
        (MAX_LINE_VALUES + 1, false),
    ] {
        let log = format!("{META}\n{}\n", line_of_values(values));
        let entry = &entries(log.as_bytes()).unwrap()[0];
        assert_eq!(matches!(entry, Entry::Event { .. }), read, "{values}");
        assert_eq!(matches!(entry, Entry::TooLong { .. }), !read, "{values}");
    }
}

#[test]
fn text_in_a_string_is_not_counted_as_values() {
    let text = r#"\" ,,, \\"#.repeat(MAX_LINE_VALUES);
    let log = format!("{META}\n{{\"type\":\"event\",\"event\":{{\"event_id\":\"{text}\"}}}}\n");
    assert!(matches!(
        entries(log.as_bytes()).unwrap()[..],
        [Entry::Event { .. }]
    ));
}

#[test]
fn the_line_that_has_not_ended_can_be_asked_for() {
    let mut lines = Lines::new(&b"ab\ncd"[..], 2);
    assert!(lines.unfinished().is_none());
    assert!(lines.next_line().unwrap().is_some());
    assert!(lines.unfinished().is_none());
    assert!(lines.next_line().unwrap().is_none());
    assert!(matches!(
        lines.unfinished(),
        Some(Line::Whole {
            at: 3,
            bytes: b"cd"
        })
    ));

    let mut lines = Lines::new(&b"abc"[..], 2);
    assert!(lines.next_line().unwrap().is_none());
    assert!(matches!(lines.unfinished(), Some(Line::TooLong { at: 0 })));
}

#[test]
fn multi_is_followed_to_its_depth_limit_and_what_is_dropped_is_said() {
    let nested = |depth: usize| {
        let mut canonical = String::from(r#"{"shell_command":{"command":"x"}}"#);
        for _ in 0..depth {
            canonical = format!(r#"{{"multi":{{"actions":[{canonical}]}}}}"#);
        }
        canonical
    };
    let depth_of = |action: &Action| {
        let mut depth = 0;
        let mut part = action.canonical.as_ref().unwrap();
        while let Some(multi) = &part.multi {
            (depth, part) = (depth + 1, &multi.actions[0]);
        }
        depth
    };
    let limit = harbormaster_atif::MAX_MULTI_DEPTH;
    for (depth, dropped) in [(limit, false), (limit + 1, true), (38, true)] {
        let deep = nested(depth);
        for payload in [
            format!(r#""action":{{"canonical":{deep}}}"#),
            format!(r#""step":{{"actions":[{{}},{{"canonical":{deep}}}]}}"#),
        ] {
            let text = format!(
                "{}\n{{\"type\":\"event\",\"event\":{{{payload}}}}}\n",
                r#"{"type":"meta","meta":{"schema_version":"ATIF-v2.0","document_type":"events"}}"#
            );
            let mut reader = Reader::new(text.as_bytes());
            let Some(Entry::Event { event, .. }) = reader.next_entry().unwrap() else {
                panic!("no event");
            };
            let action = event.action.as_ref();
            let action = action.unwrap_or_else(|| &event.step.as_ref().unwrap().actions[1]);
            assert_eq!(depth_of(action), depth.min(limit), "{depth}");
            let next = reader.next_entry().unwrap();
            assert_eq!(matches!(next, Some(Entry::TooDeep { .. })), dropped);
            assert_eq!(next.is_none(), !dropped);
        }
    }
}

#[test]
fn a_shallow_action_after_a_deep_one_does_not_hide_what_was_left_out() {
    let limit = harbormaster_atif::MAX_MULTI_DEPTH;
    let mut deep = String::from("{}");
    for _ in 0..=limit {
        deep = format!(r#"{{"multi":{{"actions":[{deep}]}}}}"#);
    }
    let meta = r#"{"type":"meta","meta":{"schema_version":"ATIF-v2.0","document_type":"events"}}"#;
    let mut inner = String::from("{}");
    for _ in 0..limit {
        inner = format!(r#"{{"multi":{{"actions":[{inner}]}}}}"#);
    }
    for payload in [
        format!(r#""action":{{"canonical":{{"multi":{{"actions":[{inner},{{}}]}}}}}}"#),
        format!(r#""step":{{"actions":[{{"canonical":{deep}}},{{"canonical":{{}}}}]}}"#),
    ] {
        let text = format!("{meta}\n{{\"type\":\"event\",\"event\":{{{payload}}}}}\n");
        let mut reader = Reader::new(text.as_bytes());
        assert!(matches!(
            reader.next_entry().unwrap(),
            Some(Entry::Event { .. })
        ));
        assert!(matches!(
            reader.next_entry().unwrap(),
            Some(Entry::TooDeep { .. })
        ));
    }
}

/// The depth is written out, so that a change of it is seen here.
#[test]
fn multi_is_read_as_deep_as_stated_and_no_deeper() {
    let meta = r#"{"type":"meta","meta":{"schema_version":"ATIF-v2.0","document_type":"events"}}"#;
    let four = r#"{"multi":{"actions":[{"multi":{"actions":[{"multi":{"actions":[{"multi":{"actions":[{}]}}]}}]}}]}}"#;
    let five = format!(r#"{{"multi":{{"actions":[{four}]}}}}"#);
    for (canonical, left_out) in [(four, false), (five.as_str(), true)] {
        let text = format!(
            "{meta}\n{{\"type\":\"event\",\"event\":{{\"action\":{{\"canonical\":{canonical}}}}}}}\n"
        );
        let read = entries(text.as_bytes()).unwrap();
        assert_eq!(matches!(read[..], [_, Entry::TooDeep { .. }]), left_out);
        assert_eq!(matches!(read[..], [_]), !left_out);
    }
}
