use harbormaster_atif::{Event, NAMESPACE, Outcome, has_more_values};
use harbormaster_atif_writer::{Run, Translator};
use serde_json::{Value, json};

const FALLBACK: &str = "2026-01-01T00:00:00.000Z";

struct Fed {
    translator: Translator,
    at: u64,
    events: Vec<Value>,
}

impl Fed {
    fn new() -> Self {
        let run = Run {
            id: "fix-1".to_owned(),
            session: "fix".to_owned(),
            task: Some("add-sum".to_owned()),
        };
        Self {
            translator: Translator::new(run),
            at: 0,
            events: Vec::new(),
        }
    }

    /// The events that this line gives.
    fn text(&mut self, line: &str) -> Vec<Value> {
        let events = self.translator.line(line.as_bytes(), self.at, FALLBACK);
        self.at += line.len() as u64 + 1;
        self.keep(events)
    }

    fn line(&mut self, line: Value) -> Vec<Value> {
        self.text(&line.to_string())
    }

    fn keep(&mut self, events: Vec<(String, Event)>) -> Vec<Value> {
        let events: Vec<Value> = events
            .iter()
            .map(|(_, event)| serde_json::to_value(event).unwrap())
            .collect();
        self.events.extend(events.clone());
        events
    }

    fn finish(&mut self) -> Value {
        let events = self.translator.finish(None, false, FALLBACK);
        self.keep(events).pop().unwrap()
    }

    /// The records of the action with this id, joined.
    fn action(&self, id: &str) -> Value {
        let mut joined = serde_json::Map::new();
        for event in &self.events {
            if event["action"]["action_id"] == id {
                joined.extend(event["action"].as_object().unwrap().clone());
            }
        }
        Value::Object(joined)
    }

    fn all(&self) -> String {
        serde_json::to_string(&self.events).unwrap()
    }
}

fn ours(event: &Value) -> &Value {
    &event["trajectory"]["extensions"][NAMESPACE]
}

fn init() -> Value {
    json!({"type": "system", "subtype": "init", "session_id": "s", "cwd": "/work/app",
        "model": "example-model-1", "claude_code_version": "1.0.0",
        "tools": ["Bash"], "slash_commands": ["hidden-init-text"]})
}

fn stamp(second: u32) -> String {
    format!("2026-02-03T10:00:{second:02}.000Z")
}

fn assistant(second: u32, blocks: Value) -> Value {
    json!({"type": "assistant", "timestamp": stamp(second), "parent_tool_use_id": null,
        "message": {"id": "msg-1", "role": "assistant", "content": blocks}})
}

fn tool_use(id: &str, name: &str, input: Value) -> Value {
    json!({"type": "tool_use", "id": id, "name": name, "input": input})
}

fn call(second: u32, id: &str, name: &str, input: Value) -> Value {
    assistant(second, json!([tool_use(id, name, input)]))
}

fn result(
    second: u32,
    id: &str,
    content: Value,
    is_error: Option<bool>,
    structured: Value,
) -> Value {
    let mut block = json!({"type": "tool_result", "tool_use_id": id, "content": content});
    if let Some(is_error) = is_error {
        block["is_error"] = json!(is_error);
    }
    json!({"type": "user", "timestamp": stamp(second), "parent_tool_use_id": null,
        "message": {"role": "user", "content": [block]}, "tool_use_result": structured})
}

fn turn_end(cost: f64, is_error: bool) -> Value {
    json!({"type": "result", "subtype": if is_error { "error_max_turns" } else { "success" },
        "is_error": is_error, "total_cost_usd": cost, "result": "hidden-result-text",
        "usage": {"input_tokens": 1, "cache_creation_input_tokens": 20,
            "cache_read_input_tokens": 300, "output_tokens": 4000}})
}

#[test]
fn begin_and_end_describe_the_run() {
    let mut fed = Fed::new();
    let begin = fed.line(init());
    assert_eq!(
        begin,
        [json!({"event_id": "begin", "timestamp": FALLBACK,
            "trajectory": {
                "agent": {"name": "claude-code", "version": "1.0.0",
                    "model": {"name": "example-model-1"}},
                "environments": [{"cwd": "/work/app"}],
                "extensions": {NAMESPACE: {"run_id": "fix-1", "session": "fix",
                    "task": "add-sum", "cut": 0, "unreadable": 0, "unknown": 0, "replaced": 0}}},
            "extensions": {NAMESPACE: {"time_estimated": true}}})]
    );
    assert!(fed.line(init()).is_empty());
    fed.line(turn_end(0.25, false));
    let end = fed.finish();
    assert_eq!(end["event_id"], "end");
    assert_eq!(end["trajectory"]["status"], "completed");
    assert_eq!(
        end["trajectory"]["final_metrics"],
        json!({"total_input_tokens": 321, "total_output_tokens": 4000,
            "total_cache_read_tokens": 300, "total_cache_write_tokens": 20})
    );
    assert_eq!(ours(&end)["cost_usd"], 0.25);
    assert!(!fed.all().contains("hidden-"));
}

#[test]
fn usage_is_summed_and_the_last_cost_that_is_not_zero_is_kept() {
    let mut fed = Fed::new();
    fed.line(turn_end(0.5, false));
    fed.line(turn_end(0.75, false));
    fed.line(turn_end(0.0, true));
    let end = fed.finish();
    assert_eq!(
        end["trajectory"]["final_metrics"]["total_input_tokens"],
        963
    );
    assert_eq!(
        end["trajectory"]["final_metrics"]["total_output_tokens"],
        12000
    );
    assert_eq!(ours(&end)["cost_usd"], 0.75);
    assert_eq!(end["trajectory"]["status"], "failed");
}

#[test]
fn a_run_without_a_result_is_lost_and_a_given_outcome_and_cut_are_written() {
    let mut fed = Fed::new();
    let end = fed.finish();
    assert_eq!(end["trajectory"]["status"], "lost");
    assert_eq!(end["trajectory"].get("final_metrics"), None);
    assert_eq!(fed.events[0]["event_id"], "begin");

    let mut fed = Fed::new();
    let events = fed
        .translator
        .finish(Some(Outcome::Cancelled), true, FALLBACK);
    let end = fed.keep(events).pop().unwrap();
    assert_eq!(end["trajectory"]["status"], "cancelled");
    assert_eq!(ours(&end)["cut"], 1);
}

#[test]
fn several_blocks_of_a_line_have_numbered_ids_and_the_bare_one_last() {
    let mut fed = Fed::new();
    fed.line(init());
    let at = fed.at;
    let events = fed.line(assistant(
        1,
        json!([
            {"type": "thinking", "thinking": "hidden-thinking"},
            {"type": "text", "text": "Looking."},
            tool_use("call-1", "Bash", json!({"command": "ls", "description": "List"})),
            tool_use("call-2", "Bash", json!({"command": "pwd"})),
        ]),
    ));
    let ids: Vec<&Value> = events.iter().map(|event| &event["event_id"]).collect();
    assert_eq!(
        ids,
        [
            &json!(format!("b{at}#1")),
            &json!(format!("b{at}#2")),
            &json!(format!("b{at}"))
        ]
    );
    assert_eq!(
        events[0]["step"],
        json!({"source": "agent", "content": [{"text": "Looking."}]})
    );
    assert_eq!(events[0]["response_id"], "msg-1");
    assert_eq!(
        events[1]["action"],
        json!({"action_id": "call-1", "name": "Bash",
            "arguments": {"command": "ls", "description": "List"},
            "canonical": {"shell_command": {"command": "ls"}}})
    );
    assert_eq!(events[1]["response_id"], "msg-1");
    assert!(!fed.all().contains("hidden-"));
}

#[test]
fn parallel_calls_get_their_results_in_any_order() {
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "Bash", json!({"command": "false"})));
    fed.line(call(
        1,
        "call-2",
        "Read",
        json!({"file_path": "/work/app/a.rs"}),
    ));
    fed.line(result(
        2,
        "call-2",
        json!("hidden-file-text"),
        None,
        json!({}),
    ));
    fed.line(result(
        3,
        "call-1",
        json!("it broke"),
        Some(true),
        json!("Error: it broke"),
    ));
    assert_eq!(fed.action("call-1")["errored"], true);
    assert_eq!(
        fed.action("call-1")["output"],
        json!([{"text": "it broke"}])
    );
    let read = fed.action("call-2");
    assert_eq!(read["errored"], false);
    assert_eq!(
        read["output"],
        json!([{"text": "", "modified_fields": {"text": {
            "redactions": [{"strategy": "omitted", "reason": "policy"}],
            "extensions": {NAMESPACE: {"bytes": 16}}}}}])
    );
    assert_eq!(read["arguments"], json!({"file_path": "/work/app/a.rs"}));
    assert!(!fed.all().contains("hidden-"));
}

#[test]
fn the_error_mark_may_be_true_false_or_missing() {
    let mut fed = Fed::new();
    for (id, mark) in [("yes", Some(true)), ("no", Some(false)), ("none", None)] {
        fed.line(call(1, id, "Bash", json!({"command": "ls"})));
        fed.line(result(2, id, json!("ok"), mark, json!({})));
        assert_eq!(fed.action(id)["errored"], mark == Some(true), "{id}");
    }
    assert!(!fed.all().contains("exit_code"));
}

#[test]
fn a_background_start_has_no_outcome() {
    let cases = [
        ("Bash", json!({"backgroundTaskId": "bg-1"}), Some("bg-1")),
        // Moved there by its time limit.
        (
            "Bash",
            json!({"backgroundTaskId": "bg-2", "timedOutAfterMs": 120_000}),
            Some("bg-2"),
        ),
        (
            "Agent",
            json!({"status": "async_launched", "agentId": "agent-1"}),
            Some("agent-1"),
        ),
        (
            "Agent",
            json!({"status": "remote_launched", "taskId": "far-1"}),
            Some("far-1"),
        ),
        (
            "Monitor",
            json!({"taskId": "watch-1", "timeoutMs": 1000}),
            Some("watch-1"),
        ),
        ("WebFetch", json!({"detachedToolCall": true}), None),
    ];
    for (name, structured, task) in cases {
        let mut fed = Fed::new();
        fed.line(call(1, "call-1", name, json!({"command": "cargo test"})));
        fed.line(result(2, "call-1", json!("started"), None, structured));
        let action = fed.action("call-1");
        assert_eq!(action.get("errored"), None, "{name}");
        assert_eq!(action["task_detached"], true, "{name}");
        assert_eq!(
            action.get("task_id").and_then(Value::as_str),
            task,
            "{name}"
        );
    }
}

#[test]
fn a_finished_call_or_a_failed_start_is_not_a_background_start() {
    for (name, mark, structured) in [
        (
            "Agent",
            None,
            json!({"status": "completed", "agentId": "agent-1"}),
        ),
        ("TaskUpdate", None, json!({"taskId": "1", "success": true})),
        ("Bash", Some(true), json!({"backgroundTaskId": "bg-1"})),
    ] {
        let mut fed = Fed::new();
        fed.line(call(1, "call-1", name, json!({})));
        fed.line(result(2, "call-1", json!("done"), mark, structured));
        let action = fed.action("call-1");
        assert_eq!(action["errored"], mark == Some(true), "{name}");
        assert_eq!(action.get("task_detached"), None, "{name}");
        assert_eq!(action.get("task_id"), None, "{name}");
    }
}

#[test]
fn prompts_and_file_contents_are_left_out() {
    let mut fed = Fed::new();
    fed.line(json!({"type": "user", "message": {"role": "user", "content": "hidden-prompt"}}));
    fed.line(json!({"type": "user", "message": {"role": "user",
        "content": [{"type": "text", "text": "hidden-prompt"},
            {"type": "image", "source": {"data": "hidden-image"}}]}}));
    let calls = [
        (
            "Write",
            json!({"file_path": "/work/a", "content": "hidden-content"}),
        ),
        (
            "Edit",
            json!({"file_path": "/work/a", "old_string": "hidden-old",
            "new_string": "hidden-new", "replace_all": true}),
        ),
        (
            "NotebookEdit",
            json!({"notebook_path": "/work/n", "new_source": "hidden-cell"}),
        ),
        (
            "MultiEdit",
            json!({"file_path": "/work/a", "edits": [{"old_string": "hidden-multi"}]}),
        ),
        (
            "Agent",
            json!({"description": "find callers", "prompt": "hidden-prompt"}),
        ),
        (
            "SendMessage",
            json!({"to": "helper", "message": "hidden-message"}),
        ),
        ("Workflow", json!({"script": "hidden-script"})),
    ];
    for (name, input) in calls {
        fed.line(call(1, name, name, input));
    }
    assert!(!fed.all().contains("hidden-"), "{}", fed.all());
    let write = fed.action("Write");
    assert_eq!(
        write["arguments"],
        json!({"content": "", "file_path": "/work/a"})
    );
    assert_eq!(
        write["modified_fields"]["arguments.content"]["extensions"][NAMESPACE]["bytes"],
        14
    );
    assert_eq!(
        write["canonical"],
        json!({"file_write": {"path": "/work/a"}})
    );
    assert_eq!(
        fed.action("Edit")["canonical"],
        json!({"file_write": {"path": "/work/a", "operation": "edit"}})
    );
    assert_eq!(fed.action("Edit")["arguments"]["replace_all"], true);
    assert_eq!(
        fed.action("NotebookEdit")["canonical"]["file_write"]["path"],
        "/work/n"
    );
    assert_eq!(
        fed.action("Agent")["arguments"]["description"],
        "find callers"
    );
}

#[test]
fn an_mcp_tool_is_named_in_its_canonical_form() {
    let mut fed = Fed::new();
    fed.line(call(
        1,
        "call-1",
        "mcp__tracker__get_issue",
        json!({"number": 7}),
    ));
    let action = fed.action("call-1");
    assert_eq!(
        action["canonical"],
        json!({"mcp": {"server_name": "tracker", "tool_name": "get_issue"}})
    );
    assert_eq!(action["arguments"], json!({"number": 7}));
}

#[test]
fn planted_secrets_are_masked_wherever_text_is_kept() {
    let secret = ["ghp_", "hidden0123456789abcdef"].concat();
    let mut fed = Fed::new();
    let mut start = init();
    start["cwd"] = json!(format!("/work/{secret}"));
    fed.line(start);
    fed.line(assistant(
        1,
        json!([{"type": "text", "text": format!("Use {secret}.")}]),
    ));
    let mut input = json!({"command": format!("echo {secret}"), "description": secret,
        "file_path": format!("/tmp/{secret}"), "password": "hidden-word",
        "env": {"API_KEY": "hidden-key"}, "list": [secret]});
    input[secret.as_str()] = json!(1);
    fed.line(call(1, "call-1", "Bash", input));
    fed.line(result(
        2,
        "call-1",
        json!([{"type": "text", "text": secret}]),
        None,
        json!({}),
    ));
    assert!(!fed.all().contains("hidden"), "{}", fed.all());
    let action = fed.action("call-1");
    assert_eq!(action["arguments"]["password"], "[REDACTED]");
    for field in [
        "arguments.command",
        "arguments.password",
        "canonical.shell_command.command",
    ] {
        assert_eq!(
            action["modified_fields"][field]["redactions"][0]["strategy"], "masked",
            "{field}"
        );
    }
}

#[test]
fn texts_are_cut_to_the_limits_of_their_kind() {
    let long = |length: usize| "a ".repeat(length / 2);
    let mut fed = Fed::new();
    let said = fed.line(assistant(1, json!([{"type": "text", "text": long(5000)}])));
    let content = &said.last().unwrap()["step"]["content"][0];
    assert_eq!(content["text"].as_str().unwrap().len(), 2048);
    assert_eq!(
        content["modified_fields"]["text"]["truncation"]["original_bytes"],
        5000
    );
    let path = format!("/work/{}", long(3000));
    fed.line(call(
        1,
        "call-1",
        "Bash",
        json!({"command": long(9000),
        "description": long(1000), "file_path": path}),
    ));
    fed.line(result(2, "call-1", json!(long(9000)), None, json!({})));
    let action = fed.action("call-1");
    assert_eq!(action["arguments"]["command"].as_str().unwrap().len(), 4096);
    assert_eq!(
        action["canonical"]["shell_command"]["command"],
        action["arguments"]["command"]
    );
    assert_eq!(
        action["arguments"]["description"].as_str().unwrap().len(),
        200
    );
    assert_eq!(action["arguments"]["file_path"], path);
    assert_eq!(action["output"][0]["text"].as_str().unwrap().len(), 4096);
    assert_eq!(
        action["modified_fields"]["arguments.command"]["truncation"]["original_bytes"],
        9000
    );
}

#[test]
fn only_the_first_other_arguments_are_kept() {
    let mut input = serde_json::Map::new();
    for number in 10..31 {
        input.insert(format!("field{number}"), json!(number));
    }
    input.insert("command".to_owned(), json!("ls"));
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "Bash", Value::Object(input)));
    let action = fed.action("call-1");
    let kept = action["arguments"].as_object().unwrap();
    assert_eq!(kept.len(), 21);
    assert!(kept.contains_key("command") && !kept.contains_key("field30"));
    assert_eq!(
        action["modified_fields"]["arguments"]["redactions"][0]["strategy"],
        "omitted"
    );
}

#[test]
fn images_beside_kept_output_are_marked_as_left_out() {
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "Bash", json!({"command": "ls"})));
    let content = json!([{"type": "text", "text": "one"},
        {"type": "image", "source": {"data": "hidden-image"}},
        {"type": "text", "text": "two"}]);
    fed.line(result(2, "call-1", content, None, json!({})));
    let action = fed.action("call-1");
    assert_eq!(action["output"], json!([{"text": "one\ntwo"}]));
    assert_eq!(
        action["modified_fields"]["output"]["redactions"][0]["strategy"],
        "omitted"
    );
    assert!(!fed.all().contains("hidden-"));
}

#[test]
fn a_result_without_its_call_keeps_output_only_if_it_failed() {
    let mut fed = Fed::new();
    fed.line(result(1, "good", json!("hidden-text"), None, json!({})));
    fed.line(result(2, "bad", json!("it broke"), Some(true), json!({})));
    assert_eq!(fed.action("good")["errored"], false);
    assert_eq!(fed.action("bad")["output"][0]["text"], "it broke");
    assert!(!fed.all().contains("hidden-"));
}

#[test]
fn bookkeeping_is_silent_and_other_lines_are_counted() {
    let mut fed = Fed::new();
    for kind in [
        "rate_limit_event",
        "stream_event",
        "tool_progress",
        "conversation_reset",
    ] {
        assert!(
            fed.line(json!({"type": kind, "parent_tool_use_id": "call-1"}))
                .is_empty()
        );
    }
    for subtype in [
        "thinking_tokens",
        "task_summary",
        "task_started",
        "task_progress",
        "task_updated",
        "task_notification",
        "post_turn_summary",
        "compact_boundary",
    ] {
        assert!(
            fed.line(json!({"type": "system", "subtype": subtype}))
                .is_empty()
        );
    }
    fed.line(json!({"type": "something_new"}));
    fed.line(json!({"type": "system", "subtype": "something_new"}));
    fed.line(json!({}));
    let mut replaced = call(2, "call-3", "Bash", json!({"command": "hidden-command"}));
    replaced["supersedes"] = json!(["earlier"]);
    assert!(fed.line(replaced).is_empty());
    let end = fed.finish();
    assert_eq!(ours(&end)["unknown"], 3);
    assert_eq!(ours(&end)["replaced"], 1);
    assert_eq!(ours(&end)["unreadable"], 0);
    assert!(!fed.all().contains("hidden-"));
}

#[test]
fn each_unreadable_line_gives_a_trajectory_event() {
    let mut fed = Fed::new();
    fed.line(init());
    let first = fed.text("Warning: hidden-plain-text");
    assert_eq!(ours(&first[0])["unreadable"], 1);
    assert!(fed.text("").is_empty());
    assert_eq!(ours(&fed.text("[1,2]")[0])["unreadable"], 2);
    let many = format!("{{\"type\":\"x\",\"a\":[{}1]}}", "1,".repeat(500_000));
    assert_eq!(ours(&fed.text(&many)[0])["unreadable"], 3);
    let events = fed.translator.too_long(fed.at, FALLBACK);
    assert_eq!(ours(&fed.keep(events)[0])["unreadable"], 4);
    assert!(!fed.all().contains("hidden-"));
}

#[test]
fn times_never_go_back_and_those_not_of_the_line_are_marked() {
    let mut fed = Fed::new();
    let text = json!([{"type": "text", "text": "ok"}]);
    let own = fed.line(assistant(5, text.clone())).pop().unwrap();
    assert_eq!(own["timestamp"], stamp(5));
    assert_eq!(own.get("extensions"), None);
    let mut earlier = assistant(1, text.clone());
    for time in [json!(stamp(1)), Value::Null, json!("yesterday")] {
        earlier["timestamp"] = time;
        let event = fed.line(earlier.clone()).pop().unwrap();
        assert_eq!(event["timestamp"], stamp(5));
        assert_eq!(event["extensions"][NAMESPACE]["time_estimated"], true);
    }
    assert_eq!(fed.finish()["timestamp"], stamp(5));
}

#[test]
fn the_same_input_gives_the_same_events() {
    let run = || {
        let mut fed = Fed::new();
        fed.line(init());
        fed.line(call(1, "call-1", "Bash", json!({"command": "ls"})));
        fed.line(result(2, "call-1", json!("a"), None, json!({})));
        fed.finish();
        fed.all()
    };
    assert_eq!(run(), run());
}

/// A text whose start and end differ, `over` bytes longer than the limit, and
/// what is kept of it.
fn long_text(head: usize, tail: usize, over: usize) -> (String, String) {
    let (start, end) = ("h".repeat(head), "t".repeat(tail));
    (
        format!("{start}{}{end}", "m".repeat(over)),
        format!("{start}{end}"),
    )
}

#[test]
fn the_agents_text_keeps_its_limit_at_the_start_and_at_the_end() {
    for over in [0, 1] {
        let (said, kept) = long_text(1024, 1024, over);
        let mut fed = Fed::new();
        let events = fed.line(assistant(1, json!([{"type": "text", "text": said}])));
        let content = &events.last().unwrap()["step"]["content"][0];
        assert_eq!(content["text"], kept, "{over}");
        assert_eq!(content.get("modified_fields").is_some(), over > 0);
    }
}

#[test]
fn a_command_and_its_output_keep_their_own_limits_at_each_end() {
    for over in [0, 1] {
        let (command, kept_command) = long_text(3072, 1024, over);
        let (output, kept_output) = long_text(1024, 3072, over);
        let mut fed = Fed::new();
        fed.line(call(1, "call-1", "Bash", json!({"command": command})));
        fed.line(result(2, "call-1", json!(output), None, json!({})));
        let action = fed.action("call-1");
        assert_eq!(action["arguments"]["command"], kept_command, "{over}");
        assert_eq!(action["output"][0]["text"], kept_output, "{over}");
        assert_eq!(
            action["modified_fields"].get("arguments.command").is_some(),
            over > 0
        );
        assert_eq!(
            action["output"][0].get("modified_fields").is_some(),
            over > 0
        );
    }
}

#[test]
fn a_path_and_another_argument_keep_their_limits_at_each_end() {
    for over in [0, 1] {
        let (path, kept_path) = long_text(32 << 10, 32 << 10, over);
        let (other, kept_other) = long_text(100, 100, over);
        let mut fed = Fed::new();
        fed.line(call(
            1,
            "call-1",
            "Read",
            json!({"file_path": path, "description": other}),
        ));
        let action = fed.action("call-1");
        assert_eq!(action["arguments"]["file_path"], kept_path, "{over}");
        assert_eq!(action["arguments"]["description"], kept_other, "{over}");
        assert_eq!(action.get("modified_fields").is_some(), over > 0);
    }
}

#[test]
fn a_path_under_any_of_its_names_is_kept_in_full() {
    for key in ["file_path", "notebook_path", "path"] {
        let path = format!("/work/{}", "p".repeat(300));
        let mut fed = Fed::new();
        let mut input = json!({});
        input[key] = json!(path);
        fed.line(call(1, "call-1", "Grep", input));
        assert_eq!(fed.action("call-1")["arguments"][key], path, "{key}");
    }
}

#[test]
fn a_thousand_calls_without_a_result_are_remembered_and_no_more() {
    for (open, remembered) in [(1000, true), (1001, false)] {
        let mut fed = Fed::new();
        for number in 0..open {
            let id = format!("call-{number}");
            fed.line(call(1, &id, "Bash", json!({"command": "ls"})));
        }
        // The name of the tool says that the output is kept.
        fed.line(result(2, "call-0", json!("text"), None, json!({})));
        fed.line(result(2, "call-1", json!("text"), None, json!({})));
        let text = |id| fed.action(id)["output"][0]["text"].clone();
        assert_eq!(
            text("call-0"),
            if remembered { "text" } else { "" },
            "{open}"
        );
        assert_eq!(text("call-1"), "text", "{open}");
    }
}

#[test]
fn a_structured_result_of_several_blocks_belongs_to_none_of_them() {
    let mut fed = Fed::new();
    let block = |id| json!({"type": "tool_result", "tool_use_id": id, "content": "ok"});
    fed.line(json!({"type": "user",
        "message": {"content": [block("call-1"), block("call-2")]},
        "tool_use_result": {"backgroundTaskId": "bg-1"}}));
    for id in ["call-1", "call-2"] {
        let action = fed.action(id);
        assert_eq!(action["errored"], false, "{id}");
        assert_eq!(action.get("task_detached"), None, "{id}");
        assert_eq!(action.get("task_id"), None, "{id}");
    }
}

#[test]
fn a_replayed_message_gives_nothing() {
    let mut fed = Fed::new();
    fed.line(init());
    let mut replayed = result(1, "call-1", json!("ok"), None, json!({}));
    replayed["isReplay"] = json!(true);
    assert!(fed.line(replayed).is_empty());
    assert_eq!(ours(&fed.finish())["unknown"], 0);
}

#[test]
fn an_init_after_the_first_event_still_describes_the_agent_once() {
    let mut fed = Fed::new();
    fed.line(assistant(1, json!([{"type": "text", "text": "ok"}])));
    let late = fed.line(init());
    assert_eq!(late.len(), 1);
    assert_eq!(late[0]["trajectory"]["agent"]["name"], "claude-code");
    assert_eq!(late[0]["trajectory"]["environments"][0]["cwd"], "/work/app");
    assert!(fed.line(init()).is_empty());
}

#[test]
fn a_powershell_command_is_a_shell_command() {
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "PowerShell", json!({"command": "dir"})));
    fed.line(result(2, "call-1", json!("a.rs"), None, json!({})));
    let action = fed.action("call-1");
    assert_eq!(
        action["canonical"],
        json!({"shell_command": {"command": "dir"}})
    );
    assert_eq!(action["output"][0]["text"], "a.rs");
}

#[test]
fn the_command_of_a_monitor_is_kept_as_a_command_is() {
    let command = "c".repeat(300);
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "Monitor", json!({"command": command})));
    let action = fed.action("call-1");
    assert_eq!(action["arguments"]["command"], command);
    assert_eq!(action.get("canonical"), None);
}

#[test]
fn a_call_without_an_id_is_unknown_and_hidden_thinking_is_not() {
    let mut fed = Fed::new();
    fed.line(init());
    let blocks = json!([{"type": "redacted_thinking", "data": "hidden-data"},
        {"type": "tool_use", "name": "Bash", "input": {"command": "hidden-command"}}]);
    assert!(fed.line(assistant(1, blocks)).is_empty());
    assert_eq!(ours(&fed.finish())["unknown"], 1);
}

#[test]
fn an_image_in_output_that_is_not_kept_counts_in_its_size() {
    let image = json!({"type": "image", "source": {"data": "hidden-image"}});
    let bytes = image.to_string().len() + 3;
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "Read", json!({"file_path": "/work/a"})));
    let content = json!([{"type": "text", "text": "abc"}, image]);
    fed.line(result(2, "call-1", content, None, json!({})));
    let part = &fed.action("call-1")["output"][0];
    assert_eq!(
        part["modified_fields"]["text"]["extensions"][NAMESPACE]["bytes"],
        bytes
    );
}

#[test]
fn a_masked_argument_name_and_written_path_are_marked() {
    let secret = ["ghp_", "hidden0123456789abcdef"].concat();
    let mut input = json!({"file_path": format!("/tmp/{secret}")});
    input[secret.as_str()] = json!("plain");
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "Write", input));
    let action = fed.action("call-1");
    for field in ["arguments.[REDACTED]", "canonical.file_write.path"] {
        assert_eq!(
            action["modified_fields"][field]["redactions"][0]["strategy"], "masked",
            "{field}"
        );
    }
}

#[test]
fn a_number_under_a_secret_name_is_masked_only_for_a_password() {
    let mut fed = Fed::new();
    let input = json!({"max_tokens": 5, "api_token": 7, "password": 123});
    fed.line(call(1, "call-1", "Tool", input));
    assert_eq!(
        fed.action("call-1")["arguments"],
        json!({"api_token": 7, "max_tokens": 5, "password": "[REDACTED]"})
    );
}

#[test]
fn a_yes_or_no_under_a_secret_name_is_masked_only_for_a_password() {
    let mut fed = Fed::new();
    let input = json!({"api_token": true, "bypass_token": false, "db_password": true});
    fed.line(call(1, "call-1", "Tool", input));
    assert_eq!(
        fed.action("call-1")["arguments"],
        json!({"api_token": true, "bypass_token": false, "db_password": "[REDACTED]"})
    );
}

#[test]
fn an_argument_under_any_name_of_a_secret_is_masked_whatever_its_case() {
    let mut fed = Fed::new();
    let input = json!({"api_token": "hidden-word", "DB_PASSWORD": 12345,
        "password": -1.5, "my_PASSWORD_on": false});
    fed.line(call(1, "call-1", "Tool", input));
    assert_eq!(
        fed.action("call-1")["arguments"],
        json!({"api_token": "[REDACTED]", "DB_PASSWORD": "[REDACTED]",
            "password": "[REDACTED]", "my_PASSWORD_on": "[REDACTED]"})
    );
}

#[test]
fn a_line_of_500_000_values_is_read_and_one_more_is_not() {
    let line = |ones: usize| format!("{{\"type\":\"odd\",\"a\":[{}1]}}", "1,".repeat(ones));
    let over = |ones| has_more_values(line(ones).as_bytes(), 500_000);
    let most = (499_000..501_000).find(|&ones| over(ones + 1)).unwrap();
    assert!(!over(most));
    let mut fed = Fed::new();
    assert!(fed.text(&line(most)).is_empty());
    assert_eq!(ours(&fed.text(&line(most + 1))[1])["unreadable"], 1);
}

#[test]
fn an_empty_list_of_replaced_messages_replaces_nothing() {
    let mut fed = Fed::new();
    fed.line(init());
    let mut line = call(1, "call-1", "Bash", json!({"command": "ls"}));
    line["supersedes"] = json!([]);
    assert_eq!(fed.line(line).len(), 1);
    assert_eq!(ours(&fed.finish())["replaced"], 0);
}

#[test]
fn argument_names_that_are_masked_to_the_same_keep_both_values() {
    let first = ["ghp_", "hidden0123456789abcdef"].concat();
    let second = ["ghp_", "hidden9876543210fedcba"].concat();
    let third = ["ghp_", "hiddenzzzz0123456789ab"].concat();
    let mut input = json!({});
    input[first.as_str()] = json!("one");
    input[second.as_str()] = json!("two");
    input[third.as_str()] = json!("three");
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "Tool", input));
    let action = fed.action("call-1");
    assert_eq!(
        action["arguments"],
        json!({"[REDACTED]": "one", "[REDACTED]#2": "two", "[REDACTED]#3": "three"})
    );
    for field in [
        "arguments.[REDACTED]",
        "arguments.[REDACTED]#2",
        "arguments.[REDACTED]#3",
    ] {
        assert_eq!(
            action["modified_fields"][field]["redactions"][0]["strategy"], "masked",
            "{field}"
        );
    }
}

/// The mark of the only argument of a call.
fn only_mark(name: String, value: Value) -> Value {
    let mut input = json!({});
    input[name] = value;
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "Tool", input));
    assert!(!fed.all().contains("hidden"), "{}", fed.all());
    let action = fed.action("call-1");
    let marks = action["modified_fields"].as_object().unwrap();
    assert_eq!(marks.len(), 1, "{marks:?}");
    marks.values().next().unwrap().clone()
}

fn masked(code: &str, count: u64) -> Value {
    json!({"strategy": "masked", "reason": "secret", "code": code, "count": count})
}

#[test]
fn the_mark_of_an_argument_tells_what_changed_in_its_name_and_in_its_value() {
    let cut = |bytes| json!({"strategy": "head_tail", "original_bytes": bytes});
    let (key, long) = (|| masked("key_prefix", 1), |bytes| "a".repeat(bytes));
    for (name, value, mark) in [
        (
            secret(),
            json!(long(500)),
            json!({"redactions": [key()], "truncation": cut(500)}),
        ),
        (
            long(300),
            json!(secret()),
            json!({"redactions": [key()], "truncation": cut(300)}),
        ),
        (
            secret(),
            json!({"password": "hidden-word"}),
            json!({"redactions": [masked("named_value", 1), key()]}),
        ),
        // Each kind has one entry, and of two cuts that of the value is given.
        (
            secret(),
            json!(secret()),
            json!({"redactions": [masked("key_prefix", 2)]}),
        ),
        (long(300), json!(long(500)), json!({"truncation": cut(500)})),
        (
            [secret(), "ftp://u:hidden-word@host.example".to_owned()].join(" "),
            json!(long(500)),
            json!({"redactions": [key(), masked("url_password", 1)], "truncation": cut(500)}),
        ),
        (
            [secret(), secret()].join(" "),
            json!([secret(), secret(), secret()].join(" ")),
            json!({"redactions": [masked("key_prefix", 5)]}),
        ),
    ] {
        assert_eq!(only_mark(name, value), mark);
    }
}

#[test]
fn values_masked_for_a_name_beside_them_or_in_their_text_are_counted_together() {
    let text = "PASSWORD=hidden-c PASSWORD=hidden-d PASSWORD=hidden-e";
    let value = json!({"password": "hidden-a", "token": "hidden-b", "note": text});
    let mark = json!({"redactions": [masked("named_value", 5)]});
    assert_eq!(only_mark("env".to_owned(), value), mark);
    let mark = json!({"redactions": [masked("named_value", 1)]});
    assert_eq!(only_mark("password".to_owned(), json!("hidden-word")), mark);
}

fn status(results: &[(&str, bool)]) -> Value {
    let mut fed = Fed::new();
    for &(subtype, is_error) in results {
        let mut line = turn_end(0.25, is_error);
        line["subtype"] = json!(subtype);
        fed.line(line);
    }
    fed.finish()["trajectory"]["status"].clone()
}

#[test]
fn a_result_fails_by_its_error_mark_or_by_an_error_subtype() {
    for subtype in [
        "error_max_turns",
        "error_max_budget_usd",
        "error_during_execution",
        "error_max_structured_output_retries",
    ] {
        assert_eq!(status(&[(subtype, false)]), "failed", "{subtype}");
    }
    assert_eq!(status(&[("success", true)]), "failed");
    assert_eq!(status(&[("success", false)]), "completed");
    assert_eq!(status(&[("error", false)]), "failed");
    assert_eq!(status(&[("no_error", false)]), "completed");
}

#[test]
fn the_last_result_says_how_the_run_ended() {
    let failed = ("error_during_execution", true);
    let good = ("success", false);
    assert_eq!(status(&[failed, good]), "completed");
    assert_eq!(status(&[good, failed]), "failed");
}

#[test]
fn a_line_of_8_mib_is_read_and_one_byte_more_is_not() {
    let line = |length: usize| {
        let frame = r#"{"type":"odd","a":""}"#.len();
        format!(r#"{{"type":"odd","a":"{}"}}"#, "a".repeat(length - frame))
    };
    let mut fed = Fed::new();
    assert!(fed.text(&line(8 << 20)).is_empty());
    let events = fed.text(&line((8 << 20) + 1));
    assert_eq!(ours(&events[1])["unreadable"], 1);
}

#[test]
fn a_value_under_a_secret_name_is_masked_at_any_depth() {
    let input = json!({
        "env": {"password": {"value": "hidden-one"}},
        "list": [{"PASSWORDS": ["hidden-two"]}, {"PASSWORDS": ["hidden-three"]}],
        "options": {"api_token": 7, "secret": null, "password": 12345},
        "plain": {"name": "kept"},
    });
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "Tool", input));
    assert!(!fed.all().contains("hidden-"), "{}", fed.all());
    assert!(!fed.all().contains("12345"), "{}", fed.all());
    let action = fed.action("call-1");
    assert_eq!(
        action["arguments"],
        json!({
            "env": {"password": "[REDACTED]"},
            "list": [{"PASSWORDS": "[REDACTED]"}, {"PASSWORDS": "[REDACTED]"}],
            "options": {"api_token": 7, "secret": null, "password": "[REDACTED]"},
            "plain": {"name": "kept"},
        })
    );
    for field in ["arguments.env", "arguments.list", "arguments.options"] {
        assert_eq!(
            action["modified_fields"][field]["redactions"][0]["code"], "named_value",
            "{field}"
        );
    }
    assert_eq!(action["modified_fields"].get("arguments.plain"), None);
}

#[test]
fn a_nested_secret_is_masked_in_an_argument_that_is_also_cut() {
    let input = json!({"env": {"password": ["hidden-one"], "note": "a ".repeat(200)}});
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "Tool", input));
    assert!(!fed.all().contains("hidden-"), "{}", fed.all());
    let mark = &fed.action("call-1")["modified_fields"]["arguments.env"];
    assert_eq!(mark["redactions"][0]["code"], "named_value");
    assert_eq!(mark["truncation"]["strategy"], "head_tail");
}

#[test]
fn a_null_under_a_secret_name_is_no_secret() {
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "Tool", json!({"password": null})));
    let action = fed.action("call-1");
    assert_eq!(action["arguments"], json!({"password": null}));
    assert_eq!(action.get("modified_fields"), None);
}

#[test]
fn an_empty_text_block_gives_no_step() {
    let mut fed = Fed::new();
    fed.line(init());
    let blocks = json!([{"type": "text", "text": ""}]);
    assert!(fed.line(assistant(1, blocks)).is_empty());
}

#[test]
fn the_output_of_a_monitor_is_left_out() {
    let mut fed = Fed::new();
    fed.line(call(
        1,
        "call-1",
        "Monitor",
        json!({"command": "tail -f log"}),
    ));
    fed.line(result(2, "call-1", json!("hidden-output"), None, json!({})));
    let part = &fed.action("call-1")["output"][0];
    assert_eq!(part["text"], "");
    assert!(!fed.all().contains("hidden-"));
}

#[test]
fn the_size_of_left_out_text_is_in_bytes() {
    let mut fed = Fed::new();
    let input = json!({"file_path": "/work/a", "content": "éé"});
    fed.line(call(1, "call-1", "Write", input));
    fed.line(call(1, "call-2", "Read", json!({"file_path": "/work/a"})));
    fed.line(result(2, "call-2", json!("ééé"), None, json!({})));
    let write = fed.action("call-1");
    let read = fed.action("call-2");
    for (mark, bytes) in [
        (&write["modified_fields"]["arguments.content"], 4),
        (&read["output"][0]["modified_fields"]["text"], 6),
    ] {
        assert_eq!(mark["extensions"][NAMESPACE]["bytes"], bytes);
    }
}

#[test]
fn a_prompt_argument_of_any_tool_is_left_out() {
    let mut fed = Fed::new();
    fed.line(call(
        1,
        "call-1",
        "WebFetch",
        json!({"url": "https://example.com", "prompt": "hidden-prompt"}),
    ));
    let action = fed.action("call-1");
    assert_eq!(action["arguments"]["prompt"], "");
    assert_eq!(
        action["modified_fields"]["arguments.prompt"]["extensions"][NAMESPACE]["bytes"],
        13
    );
    assert!(!fed.all().contains("hidden-"), "{}", fed.all());
}

fn secret() -> String {
    ["ghp_", "hidden0123456789abcdef"].concat()
}

#[test]
fn a_secret_in_a_tool_name_is_masked() {
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", &secret(), json!({})));
    assert_eq!(fed.action("call-1")["name"], "[REDACTED]");
    assert!(!fed.all().contains("hidden"), "{}", fed.all());
}

#[test]
fn the_id_of_a_message_is_masked_and_otherwise_kept_in_full() {
    for (id, kept) in [
        (secret(), "[REDACTED]".to_owned()),
        ("n".repeat(64 << 10), "n".repeat(64 << 10)),
    ] {
        let mut fed = Fed::new();
        let mut line = call(1, "call-1", "Bash", json!({"command": "ls"}));
        line["message"]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type": "text", "text": "Looking."}));
        line["message"]["id"] = json!(id);
        fed.line(init());
        for event in fed.line(line) {
            assert_eq!(event["response_id"], kept);
        }
        assert!(!fed.all().contains("hidden"), "{}", fed.all());
    }
}

#[test]
fn a_secret_in_the_name_of_an_mcp_server_or_tool_is_masked() {
    let secret = secret();
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", &format!("mcp__a__{secret}"), json!({})));
    fed.line(call(1, "call-2", &format!("mcp__{secret}__b"), json!({})));
    assert_eq!(
        fed.action("call-1")["canonical"]["mcp"]["tool_name"],
        "[REDACTED]"
    );
    assert_eq!(
        fed.action("call-2")["canonical"]["mcp"]["server_name"],
        "[REDACTED]"
    );
    assert!(!fed.all().contains("hidden"), "{}", fed.all());
}

#[test]
fn a_secret_in_the_id_of_a_call_is_masked_and_its_records_still_join() {
    let id = format!("call {}", secret());
    let mut fed = Fed::new();
    fed.line(call(1, &id, "Bash", json!({"command": "ls"})));
    fed.line(result(2, &id, json!("text"), None, json!({})));
    let action = fed.action("call [REDACTED]");
    assert_eq!(action["name"], "Bash");
    assert_eq!(action["errored"], false);
    assert_eq!(action["output"][0]["text"], "text");
    assert!(!fed.all().contains("hidden"), "{}", fed.all());
}

#[test]
fn a_secret_in_the_id_of_a_background_task_is_masked() {
    let id = format!("call {}", secret());
    let task = format!("task {}", secret());
    let input = json!({"command": "ls", "run_in_background": true});
    let started = json!({"type": "system", "subtype": "task_started",
        "task_id": task, "tool_use_id": id});
    // The task is named by the result, or else only by `task_started`.
    for structured in [json!({"backgroundTaskId": task}), Value::Null] {
        let mut fed = Fed::new();
        fed.line(call(1, &id, "Bash", input.clone()));
        fed.line(started.clone());
        fed.line(result(2, &id, json!("text"), None, structured));
        assert_eq!(fed.action("call [REDACTED]")["task_id"], "task [REDACTED]");
        assert!(!fed.all().contains("hidden"), "{}", fed.all());
    }
}

#[test]
fn the_size_of_arguments_beyond_the_first_20_is_noted() {
    let mut input = serde_json::Map::new();
    for number in 10..30 {
        input.insert(format!("field{number}"), json!(number));
    }
    input.insert("field30".to_owned(), json!("abc"));
    input.insert("field31".to_owned(), json!([1, 2]));
    let mut fed = Fed::new();
    fed.line(call(1, "call-1", "Odd", Value::Object(input)));
    // As JSON: "abc" is 5 bytes and [1,2] is 5.
    assert_eq!(
        fed.action("call-1")["modified_fields"]["arguments"]["extensions"][NAMESPACE]["bytes"],
        10
    );
}

#[test]
fn a_finished_call_takes_no_place_among_the_remembered_ones() {
    let mut fed = Fed::new();
    fed.line(call(1, "open", "Bash", json!({"command": "ls"})));
    for number in 0..1000 {
        let id = format!("call-{number}");
        fed.line(call(1, &id, "Bash", json!({"command": "ls"})));
        fed.line(result(2, &id, json!("text"), None, json!({})));
    }
    // The name of the tool says that the output is kept.
    fed.line(result(3, "open", json!("late"), None, json!({})));
    assert_eq!(fed.action("open")["output"][0]["text"], "late");
}

#[test]
fn a_task_is_named_by_the_first_of_the_ids_of_its_result() {
    for (structured, named) in [
        (
            json!({"backgroundTaskId": "first", "taskId": "second", "agentId": "third"}),
            "first",
        ),
        (
            json!({"status": "async_launched", "taskId": "second", "agentId": "third"}),
            "second",
        ),
    ] {
        let mut fed = Fed::new();
        fed.line(call(1, "call-1", "Bash", json!({"command": "ls"})));
        fed.line(result(2, "call-1", json!("text"), None, structured));
        assert_eq!(fed.action("call-1")["task_id"], named);
    }
}

#[test]
fn the_events_of_the_main_conversation_carry_the_run_id() {
    let mut translator = Translator::new(Run {
        id: "fix-1".to_owned(),
        session: String::new(),
        task: None,
    });
    let lines = [
        init(),
        assistant(1, json!([{"type": "text", "text": "Looking."}])),
        call(2, "call-1", "Bash", json!({"command": "ls"})),
        result(3, "call-1", json!("text"), None, json!({})),
        json!({"type": "system", "subtype": "task_notification", "task_id": "task-1",
            "status": "completed"}),
        turn_end(0.25, false),
    ];
    let mut events = Vec::new();
    for (at, line) in (0..).zip(lines) {
        events.extend(translator.line(line.to_string().as_bytes(), at, FALLBACK));
    }
    events.extend(translator.line(b"no JSON", 100, FALLBACK));
    events.extend(translator.finish(None, false, FALLBACK));
    assert_eq!(events.len(), 7);
    for (trajectory, event) in events {
        assert_eq!(trajectory, "fix-1", "{event:?}");
    }
}
