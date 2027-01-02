use std::io::{self, ErrorKind, Write};

use harbormaster_atif::{
    Action, COST_COVERS, Entry, Event, MAX_LINE_BYTES, MAX_LINE_VALUES, NAMESPACE, OwnFields,
    Reader, Writer,
};
use serde_json::{Value, json};

const SAMPLES: [&str; 5] = [
    include_str!("data/good.atif-e.jsonl"),
    include_str!("data/failures.atif-e.jsonl"),
    include_str!("data/background.atif-e.jsonl"),
    include_str!("data/subagent.atif-e.jsonl"),
    include_str!("data/file-change.atif-e.jsonl"),
];
const TIME: &str = "2026-12-30T09:00:00.000Z";

fn lines(log: &[u8]) -> Vec<Value> {
    let log = std::str::from_utf8(log).unwrap();
    assert!(log.ends_with('\n'));
    log.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn entries(log: &[u8]) -> Vec<(String, Event)> {
    let mut reader = Reader::new(log);
    let mut entries = Vec::new();
    while let Some(entry) = reader.next_entry().unwrap() {
        match entry {
            Entry::Event {
                trajectory_id,
                event,
            } => entries.push((trajectory_id.unwrap(), *event)),
            other => panic!("not an event: {other:?}"),
        }
    }
    entries
}

fn event(action: Action) -> Event {
    Event {
        event_id: Some("b1".to_owned()),
        timestamp: Some(TIME.to_owned()),
        action: Some(action),
        ..Event::default()
    }
}

fn written(event: &Event) -> io::Result<Vec<u8>> {
    let mut log = Vec::new();
    Writer::new(&mut log, TIME)?.event("run", event)?;
    Ok(log)
}

#[test]
fn the_samples_are_written_as_they_were_read() {
    for sample in SAMPLES {
        let read = entries(sample.as_bytes());
        let mut log = Vec::new();
        let mut writer = Writer::new(&mut log, TIME).unwrap();
        for (trajectory_id, event) in &read {
            writer.event(trajectory_id, event).unwrap();
        }
        assert_eq!(entries(&log), read);
        assert_eq!(lines(&log), lines(sample.as_bytes()));
    }
}

#[test]
fn meta_comes_first() {
    let mut log = Vec::new();
    Writer::new(&mut log, TIME).unwrap();
    let meta = json!({"type": "meta", "meta": {
        "schema_version": "ATIF-v2.0", "document_type": "events", "create_time": TIME,
    }});
    assert_eq!(lines(&log), [meta]);
}

#[test]
fn unknown_values_are_left_out_and_null_is_never_written() {
    let arguments = json!({"a": null, "b": [1, null, {"c": null}], "d": ""});
    let action = Action {
        action_id: Some("call-1".to_owned()),
        arguments: arguments.as_object().cloned(),
        errored: Some(false),
        ..Action::default()
    };
    let log = written(&event(action)).unwrap();
    assert_eq!(
        lines(&log)[1]["event"],
        json!({"event_id": "b1", "timestamp": TIME, "action": {
            "action_id": "call-1",
            "arguments": {"b": [1, {}], "d": ""},
            "errored": false,
        }})
    );
}

#[test]
fn an_event_without_an_id_or_a_time_is_refused_and_nothing_is_written() {
    let whole = event(Action::default());
    let mut log = Vec::new();
    let mut writer = Writer::new(&mut log, TIME).unwrap();
    for (trajectory_id, event_id, timestamp) in [
        ("", Some("b1"), Some(TIME)),
        ("run", None, Some(TIME)),
        ("run", Some(""), Some(TIME)),
        ("run", Some("b1"), None),
        ("run", Some("b1"), Some("")),
    ] {
        let event = Event {
            event_id: event_id.map(str::to_owned),
            timestamp: timestamp.map(str::to_owned),
            ..Event::default()
        };
        let error = writer.event(trajectory_id, &event).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
    writer.event("run", &whole).unwrap();
    assert_eq!(lines(&log).len(), 2);
}

/// Takes a few bytes at a time until it has no `room`.
struct Small {
    bytes: Vec<u8>,
    room: usize,
}

impl Write for Small {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let taken = bytes.len().min(7).min(self.room);
        if taken == 0 {
            return Err(ErrorKind::StorageFull.into());
        }
        self.bytes.extend_from_slice(&bytes[..taken]);
        self.room -= taken;
        Ok(taken)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_line_is_written_whole_or_the_error_is_given() {
    let out = Small {
        bytes: Vec::new(),
        room: usize::MAX,
    };
    let mut writer = Writer::new(out, TIME).unwrap();
    writer.event("run", &event(Action::default())).unwrap();
    assert_eq!(entries(&writer.get_mut().bytes).len(), 1);
    writer.get_mut().room = 10;
    let error = writer.event("run", &event(Action::default())).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StorageFull);
}

#[test]
fn a_line_that_the_reader_would_skip_is_refused() {
    let with = |value: Value| {
        written(&event(Action {
            arguments: json!({ "a": value }).as_object().cloned(),
            ..Action::default()
        }))
    };
    let around = |log: Vec<u8>| log.split(|&byte| byte == b'\n').nth(1).unwrap().len();
    let fill = MAX_LINE_BYTES - around(with(json!("")).unwrap());
    let log = with(json!("x".repeat(fill))).unwrap();
    assert_eq!(entries(&log).len(), 1);
    assert!(with(json!("x".repeat(fill + 1))).is_err());
    assert!(with(json!(vec![0; MAX_LINE_VALUES])).is_err());
    assert!(with(json!(vec![0; MAX_LINE_VALUES - 100])).is_ok());
}

#[test]
fn our_own_fields() {
    let mut own = OwnFields {
        run_id: "fix-1".to_owned(),
        session: "fix".to_owned(),
        cut: 1,
        unreadable: 2,
        unknown: 3,
        replaced: 4,
        ..OwnFields::default()
    };
    let mut fields = json!({
        "run_id": "fix-1", "session": "fix",
        "cut": 1, "unreadable": 2, "unknown": 3, "replaced": 4,
    });
    assert_eq!(json!(own.extensions()), json!({ NAMESPACE: fields }));
    // Both are on disk, so a change to them is a change of format.
    assert_eq!(NAMESPACE, "dev.oakprow.harbormaster");
    assert_eq!(
        COST_COVERS,
        "with subagents, and with earlier spend if the session was resumed"
    );
    own.task = Some("add-sum".to_owned());
    own.cost_usd = Some(0.5);
    fields["task"] = json!("add-sum");
    fields["cost_usd"] = json!(0.5);
    fields["cost_covers"] = json!(COST_COVERS);
    assert_eq!(json!(own.extensions()), json!({ NAMESPACE: fields }));
}

#[test]
fn a_cost_that_is_no_number_is_no_cost() {
    let without = OwnFields::default().extensions();
    for cost in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let own = OwnFields {
            cost_usd: Some(cost),
            ..OwnFields::default()
        };
        assert_eq!(own.extensions(), without, "{cost}");
    }
}

#[test]
fn a_line_nested_deeper_than_the_reader_takes_is_refused() {
    let nested = |depth: usize| {
        let value = (0..depth).fold(json!("["), |inner, _| Value::Array(vec![inner]));
        written(&event(Action {
            arguments: json!({ "a": value }).as_object().cloned(),
            ..Action::default()
        }))
    };
    // The line, the event, the action and the arguments are four levels more.
    assert_eq!(entries(&nested(123).unwrap()).len(), 1);
    let error = nested(124).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
}

#[test]
fn what_is_written_can_be_taken_out_line_by_line() {
    let mut writer = Writer::new(Vec::new(), TIME).unwrap();
    let meta = std::mem::take(writer.get_mut());
    assert_eq!(lines(&meta)[0]["type"], "meta");
    let event = Event {
        event_id: Some("a".to_owned()),
        timestamp: Some(TIME.to_owned()),
        ..Event::default()
    };
    writer.event("run", &event).unwrap();
    assert_eq!(lines(writer.get_mut())[0]["event"]["event_id"], "a");
}
