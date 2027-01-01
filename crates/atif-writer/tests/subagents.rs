use harbormaster_analyzer::{Flag, Kind, Rules};
use harbormaster_atif::{Entry, Event, NAMESPACE};
use harbormaster_atif_writer::{Run, Translator};
use serde_json::{Value, json};

const FALLBACK: &str = "2026-01-01T00:00:00.000Z";
const MAIN: &str = "fix-1";
const HELPER: &str = "fix-1/agent-1";

struct Fed {
    translator: Translator,
    at: u64,
    events: Vec<(String, Value)>,
}

impl Fed {
    fn new() -> Self {
        let run = Run {
            id: MAIN.to_owned(),
            session: "fix".to_owned(),
            task: None,
        };
        let mut fed = Self {
            translator: Translator::new(run),
            at: 0,
            events: Vec::new(),
        };
        fed.line(json!({"type": "system", "subtype": "init", "cwd": "/work/app"}));
        fed
    }

    fn keep(&mut self, events: Vec<(String, Event)>) -> Vec<(String, Value)> {
        let events: Vec<(String, Value)> = events
            .into_iter()
            .map(|(trajectory, event)| (trajectory, serde_json::to_value(event).unwrap()))
            .collect();
        self.events.extend(events.clone());
        events
    }

    /// The events that this line gives.
    fn line(&mut self, line: Value) -> Vec<(String, Value)> {
        let line = line.to_string();
        let events = self.translator.line(line.as_bytes(), self.at, FALLBACK);
        self.at += line.len() as u64 + 1;
        self.keep(events)
    }

    fn finish(&mut self) -> Vec<(String, Value)> {
        let events = self.translator.finish(None, false, FALLBACK);
        self.keep(events)
    }

    /// The records of an action of one trajectory, joined.
    fn action(&self, trajectory: &str, id: &str) -> Value {
        let mut joined = serde_json::Map::new();
        for (of, event) in &self.events {
            if of == trajectory && event["action"]["action_id"] == id {
                joined.extend(event["action"].as_object().unwrap().clone());
            }
        }
        Value::Object(joined)
    }

    /// The patches of one trajectory that hold this key, its values in order.
    fn patches(&self, trajectory: &str, key: &str) -> Vec<Value> {
        self.events
            .iter()
            .filter(|(of, event)| of == trajectory && !event["trajectory"][key].is_null())
            .map(|(_, event)| event["trajectory"][key].clone())
            .collect()
    }

    fn unknown(&mut self) -> Value {
        let end = self.finish().pop().unwrap().1;
        end["trajectory"]["extensions"][NAMESPACE]["unknown"].clone()
    }

    fn all(&self) -> String {
        serde_json::to_string(&self.events).unwrap()
    }

    fn flags(&self) -> Vec<Flag> {
        let mut rules = Rules::new();
        self.events
            .iter()
            .flat_map(|(trajectory, event)| {
                rules.take(&Entry::Event {
                    trajectory_id: Some(trajectory.clone()),
                    event: Box::new(serde_json::from_value(event.clone()).unwrap()),
                })
            })
            .collect()
    }
}

fn call(id: &str, name: &str, input: Value) -> Value {
    let block = json!({"type": "tool_use", "id": id, "name": name, "input": input});
    json!({"type": "assistant", "parent_tool_use_id": null,
        "message": {"id": "msg-1", "content": [block]}})
}

fn agent_call(id: &str) -> Value {
    call(
        id,
        "Agent",
        json!({"description": "look", "prompt": "hidden-prompt"}),
    )
}

fn bash(id: &str, command: &str) -> Value {
    call(id, "Bash", json!({"command": command}))
}

fn background(id: &str, command: &str) -> Value {
    call(
        id,
        "Bash",
        json!({"command": command, "run_in_background": true}),
    )
}

fn result(id: &str, is_error: bool, structured: Value) -> Value {
    let block = json!({"type": "tool_result", "tool_use_id": id,
        "content": "some output", "is_error": is_error});
    let mut line = json!({"type": "user", "parent_tool_use_id": null,
        "message": {"content": [block]}});
    if !structured.is_null() {
        line["tool_use_result"] = structured;
    }
    line
}

fn launched(id: &str, agent: &str) -> Value {
    result(
        id,
        false,
        json!({"status": "async_launched", "agentId": agent}),
    )
}

/// The line as the subagent of this id and parent call prints it.
fn of(mut line: Value, agent: &str, parent: &str) -> Value {
    line["agent_id"] = json!(agent);
    line["parent_tool_use_id"] = json!(parent);
    line["subagent_type"] = json!("Explore");
    line
}

fn prompt() -> Value {
    json!({"type": "user",
        "message": {"content": [{"type": "text", "text": "hidden-prompt"}]}})
}

fn notification(task: &str, call: &str, status: &str) -> Value {
    json!({"type": "system", "subtype": "task_notification", "task_id": task,
        "tool_use_id": call, "status": status, "summary": "hidden-summary"})
}

#[test]
fn a_foreground_subagent_has_a_trajectory_of_its_own() {
    let mut fed = Fed::new();
    fed.line(agent_call("call-1"));
    let first = fed.line(of(prompt(), "agent-1", "call-1"));
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].0, HELPER);
    assert_eq!(
        first[0].1["trajectory"],
        json!({"parent_trajectory_id": MAIN, "parent_action_id": "call-1",
            "parent_reason": "subagent", "agent": {"name": "Explore"}})
    );
    fed.line(of(bash("call-2", "ls"), "agent-1", "call-1"));
    fed.line(of(
        result("call-2", false, Value::Null),
        "agent-1",
        "call-1",
    ));
    let at = fed.at;
    let ended = fed.line(notification("agent-1", "call-1", "completed"));
    let ids: Vec<_> = ended
        .iter()
        .map(|(of, event)| (of.as_str(), event["event_id"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(
        ids,
        [(HELPER, format!("b{at}#1")), (MAIN, format!("b{at}"))]
    );
    assert_eq!(ended[0].1["trajectory"], json!({"status": "completed"}));
    assert_eq!(
        ended[1].1["action"],
        json!({"action_id": "agent-1-end", "name": "task_end",
            "task_id": "agent-1", "errored": false})
    );
    let mut answer = result(
        "call-1",
        false,
        json!({"status": "completed", "agentId": "agent-1"}),
    );
    answer["message"]["content"][0]["content"] = json!("hidden-answer");
    fed.line(answer);
    fed.line(json!({"type": "result", "subtype": "success", "is_error": false}));
    assert_eq!(fed.unknown(), 0);
    assert_eq!(fed.action(MAIN, "call-1")["errored"], false);
    assert_eq!(fed.action(MAIN, "call-2"), json!({}));
    assert_eq!(fed.action(HELPER, "call-2")["errored"], false);
    assert_eq!(fed.patches(HELPER, "status"), [json!("completed")]);
    assert_eq!(fed.patches(HELPER, "parent_reason").len(), 1);
    assert!(!fed.all().contains("hidden-"));
    assert!(fed.flags().is_empty());
}

#[test]
fn two_background_subagents_at_once_end_as_their_notifications_say() {
    let mut fed = Fed::new();
    for (call, agent) in [
        ("call-1", "agent-1"),
        ("call-2", "agent-2"),
        ("call-3", "agent-3"),
    ] {
        fed.line(agent_call(call));
        fed.line(launched(call, agent));
    }
    fed.line(of(prompt(), "agent-1", "call-1"));
    fed.line(of(prompt(), "agent-2", "call-2"));
    fed.line(of(prompt(), "agent-3", "call-3"));
    fed.line(of(bash("call-4", "ls"), "agent-2", "call-2"));
    fed.line(of(bash("call-5", "pwd"), "agent-1", "call-1"));
    assert!(fed.patches(HELPER, "status").is_empty());
    fed.line(notification("agent-2", "call-2", "failed"));
    fed.line(notification("agent-1", "call-1", "completed"));
    fed.line(notification("agent-3", "call-3", "stopped"));
    assert_eq!(fed.patches(HELPER, "status"), [json!("completed")]);
    assert_eq!(fed.patches("fix-1/agent-2", "status"), [json!("failed")]);
    assert_eq!(fed.patches("fix-1/agent-3", "status"), [json!("cancelled")]);
    assert_eq!(fed.action(HELPER, "call-5")["name"], "Bash");
    assert_eq!(fed.action("fix-1/agent-2", "call-4")["name"], "Bash");
    let start = fed.action(MAIN, "call-1");
    assert_eq!(start["task_detached"], true);
    assert_eq!(start["task_id"], "agent-1");
    assert_eq!(start.get("errored"), None);
    assert_eq!(fed.action(MAIN, "agent-1-end")["errored"], false);
    assert_eq!(fed.action(MAIN, "agent-2-end")["errored"], true);
    let stopped = fed.action(MAIN, "agent-3-end");
    assert_eq!(stopped["name"], "task_end");
    assert_eq!(stopped.get("errored"), None);
    assert_eq!(fed.finish().len(), 1);
    assert!(!fed.all().contains("hidden-"));
}

#[test]
fn a_subagent_inside_another_hangs_from_it() {
    let mut fed = Fed::new();
    fed.line(agent_call("call-1"));
    fed.line(of(agent_call("call-2"), "agent-1", "call-1"));
    fed.line(of(
        result(
            "call-2",
            false,
            json!({"status": "async_launched", "agentId": "agent-2"}),
        ),
        "agent-1",
        "call-1",
    ));
    fed.line(of(prompt(), "agent-2", "call-2"));
    assert_eq!(
        fed.patches("fix-1/agent-2", "parent_trajectory_id"),
        [json!(HELPER)]
    );
    fed.line(notification("agent-2", "call-2", "completed"));
    assert_eq!(fed.action(HELPER, "agent-2-end")["errored"], false);
    assert_eq!(fed.action(MAIN, "agent-2-end"), json!({}));
}

#[test]
fn a_subagent_resumed_by_another_call_keeps_its_trajectory() {
    let mut fed = Fed::new();
    fed.line(agent_call("call-1"));
    fed.line(of(prompt(), "agent-1", "call-1"));
    fed.line(notification("agent-1", "call-1", "completed"));
    fed.line(result(
        "call-1",
        false,
        json!({"status": "completed", "agentId": "agent-1"}),
    ));
    fed.line(call(
        "call-2",
        "SendMessage",
        json!({"to": "agent-1", "message": "hidden-message"}),
    ));
    fed.line(of(bash("call-3", "ls"), "agent-1", "call-2"));
    fed.line(notification("agent-1", "call-2", "failed"));
    assert_eq!(fed.patches(HELPER, "parent_action_id"), [json!("call-1")]);
    assert_eq!(
        fed.patches(HELPER, "status"),
        [json!("completed"), json!("failed")]
    );
    assert_eq!(fed.action(MAIN, "agent-1-end")["errored"], false);
    assert_eq!(fed.action(MAIN, "agent-1-end-2")["errored"], true);
    assert_eq!(fed.finish().len(), 1);
    assert!(!fed.all().contains("hidden-"));
}

#[test]
fn a_task_that_is_not_known_ends_in_the_main_trajectory() {
    let mut fed = Fed::new();
    let events = fed.line(notification("task-9", "call-9", "failed"));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, MAIN);
    assert_eq!(fed.action(MAIN, "task-9-end")["errored"], true);
    assert!(
        fed.line(json!({"type": "system", "subtype": "task_notification"}))
            .is_empty()
    );
}

#[test]
fn a_subagent_without_agent_id_ends_with_its_call() {
    let mut fed = Fed::new();
    fed.line(agent_call("call-1"));
    let mut line = of(bash("call-2", "ls"), "agent-1", "call-1");
    line.as_object_mut().unwrap().remove("agent_id");
    line.as_object_mut().unwrap().remove("subagent_type");
    let events = fed.line(line);
    assert_eq!(events[0].0, "fix-1/call-1");
    assert_eq!(events[0].1["trajectory"]["agent"]["name"], "subagent");
    fed.line(result("call-1", true, Value::Null));
    assert_eq!(fed.patches("fix-1/call-1", "status"), [json!("failed")]);
}

#[test]
fn a_subagent_with_no_end_gets_the_status_of_the_run() {
    let mut fed = Fed::new();
    fed.line(agent_call("call-1"));
    fed.line(launched("call-1", "agent-1"));
    fed.line(of(prompt(), "agent-1", "call-1"));
    fed.line(json!({"type": "result", "subtype": "success", "is_error": false}));
    let last = fed.finish();
    let ids: Vec<_> = last
        .iter()
        .map(|(of, event)| (of.as_str(), event["event_id"].as_str().unwrap()))
        .collect();
    assert_eq!(ids, [(HELPER, "end"), (MAIN, "end")]);
    assert_eq!(last[0].1["trajectory"], json!({"status": "completed"}));
}

#[test]
fn a_replaced_line_of_a_subagent_starts_no_trajectory() {
    let mut fed = Fed::new();
    let mut line = of(bash("call-2", "hidden-command"), "agent-1", "call-1");
    line["supersedes"] = json!(["earlier"]);
    assert!(fed.line(line).is_empty());
    assert_eq!(fed.finish().len(), 1);
}

#[test]
fn lines_of_subagents_over_the_limit_are_counted_as_unknown() {
    let mut fed = Fed::new();
    for number in 1..=256 {
        let events = fed.line(of(prompt(), &format!("agent-{number}"), "call-1"));
        assert_eq!(events.len(), 1);
    }
    assert!(
        fed.line(of(bash("call-2", "ls"), "agent-257", "call-1"))
            .is_empty()
    );
    assert_eq!(
        fed.line(of(bash("call-3", "ls"), "agent-256", "call-1"))
            .len(),
        1
    );
    assert_eq!(fed.unknown(), 1);
}

#[test]
fn a_background_test_that_failed_counts_as_a_failure() {
    let mut fed = Fed::new();
    for number in 1..=4 {
        let (call, task) = (format!("call-{number}"), format!("task-{number}"));
        fed.line(background(&call, "cargo test"));
        fed.line(result(&call, false, json!({"backgroundTaskId": task})));
        assert!(fed.flags().is_empty());
        fed.line(notification(&task, &call, "failed"));
    }
    let flags = fed.flags();
    assert_eq!(flags.len(), 1);
    assert_eq!(flags[0].flag, Kind::RepeatFailure);
    assert_eq!(flags[0].command.as_deref(), Some("cargo test"));
}

/// A subagent's lines carry no structured result, so the call and
/// `task_started` have to say that it went to the background.
#[test]
fn a_background_test_of_a_subagent_counts_as_a_failure() {
    let mut fed = Fed::new();
    fed.line(agent_call("call-0"));
    for number in 1..=4 {
        let (call, task) = (format!("call-{number}"), format!("task-{number}"));
        fed.line(of(background(&call, "cargo test"), "agent-1", "call-0"));
        fed.line(json!({"type": "system", "subtype": "task_started",
            "task_id": task, "tool_use_id": call, "prompt": "hidden-prompt"}));
        fed.line(of(result(&call, false, Value::Null), "agent-1", "call-0"));
        let start = fed.action(HELPER, &call);
        assert_eq!(start["task_detached"], true);
        assert_eq!(start["task_id"], task.as_str());
        assert_eq!(start.get("errored"), None);
        fed.line(notification(&task, &call, "failed"));
        assert_eq!(fed.action(HELPER, &format!("{task}-end"))["errored"], true);
    }
    assert_eq!(fed.flags()[0].flag, Kind::RepeatFailure);
    assert!(!fed.all().contains("hidden-"));
}

#[test]
fn a_background_call_without_a_known_task_is_not_a_success() {
    let mut fed = Fed::new();
    fed.line(background("call-1", "cargo test"));
    fed.line(result("call-1", false, Value::Null));
    let start = fed.action(MAIN, "call-1");
    assert_eq!(start["task_detached"], true);
    assert_eq!(start.get("errored"), None);
    fed.line(background("call-2", "cargo test"));
    fed.line(result("call-2", true, Value::Null));
    assert_eq!(fed.action(MAIN, "call-2")["errored"], true);
}

fn run_result(is_error: bool) -> Value {
    json!({"type": "result", "subtype": "success", "is_error": is_error})
}

#[test]
fn a_subagent_with_no_end_fails_or_is_lost_as_the_run_is() {
    for (last, status) in [(Some(run_result(true)), "failed"), (None, "lost")] {
        let mut fed = Fed::new();
        fed.line(of(prompt(), "agent-1", "call-1"));
        if let Some(last) = last {
            fed.line(last);
        }
        fed.finish();
        assert_eq!(fed.patches(HELPER, "status"), [json!(status)]);
    }
}

#[test]
fn a_foreground_subagent_inside_another_ends_in_the_outer_one() {
    let mut fed = Fed::new();
    fed.line(agent_call("call-1"));
    fed.line(of(agent_call("call-2"), "agent-1", "call-1"));
    fed.line(of(prompt(), "agent-2", "call-2"));
    fed.line(notification("agent-2", "call-2", "completed"));
    assert_eq!(fed.action(HELPER, "agent-2-end")["errored"], false);
    assert_eq!(fed.action(MAIN, "agent-2-end"), json!({}));
}

#[test]
fn a_task_sent_to_the_background_again_ends_a_second_time() {
    let mut fed = Fed::new();
    for (call, status) in [("call-1", "completed"), ("call-2", "failed")] {
        fed.line(background(call, "cargo test"));
        fed.line(result(call, false, json!({"backgroundTaskId": "task-1"})));
        fed.line(notification("task-1", call, status));
    }
    assert_eq!(fed.action(MAIN, "task-1-end")["errored"], false);
    assert_eq!(fed.action(MAIN, "task-1-end-2")["errored"], true);
}

#[test]
fn a_resumed_subagent_with_no_end_gets_the_status_of_the_run() {
    let mut fed = Fed::new();
    fed.line(of(prompt(), "agent-1", "call-1"));
    fed.line(notification("agent-1", "call-1", "completed"));
    fed.line(of(bash("call-3", "ls"), "agent-1", "call-2"));
    fed.line(run_result(true));
    fed.finish();
    assert_eq!(
        fed.patches(HELPER, "status"),
        [json!("completed"), json!("failed")]
    );
}

#[test]
fn a_notification_without_a_call_ends_the_subagent_of_its_task() {
    let mut fed = Fed::new();
    fed.line(of(prompt(), "agent-1", "call-1"));
    let mut line = notification("agent-1", "call-1", "failed");
    line.as_object_mut().unwrap().remove("tool_use_id");
    fed.line(line);
    assert_eq!(fed.patches(HELPER, "status"), [json!("failed")]);
}

#[test]
fn a_notification_for_its_call_ends_a_subagent_without_agent_id() {
    let mut fed = Fed::new();
    let mut line = of(prompt(), "agent-1", "call-1");
    line.as_object_mut().unwrap().remove("agent_id");
    fed.line(line);
    fed.line(notification("task-1", "call-1", "failed"));
    assert_eq!(fed.patches("fix-1/call-1", "status"), [json!("failed")]);
}

#[test]
fn background_results_that_share_a_structured_part_are_not_successes() {
    let mut fed = Fed::new();
    fed.line(background("call-1", "cargo test"));
    fed.line(background("call-2", "cargo doc"));
    let mut line = result("call-1", false, json!({"backgroundTaskId": "task-1"}));
    let mut second = line["message"]["content"][0].clone();
    second["tool_use_id"] = json!("call-2");
    line["message"]["content"]
        .as_array_mut()
        .unwrap()
        .push(second);
    fed.line(line);
    for call in ["call-1", "call-2"] {
        let start = fed.action(MAIN, call);
        assert_eq!(start["task_detached"], true);
        assert_eq!(start.get("errored"), None);
    }
}

#[test]
fn a_null_structured_part_is_no_structured_part() {
    let mut fed = Fed::new();
    fed.line(background("call-1", "cargo test"));
    let mut line = result("call-1", false, Value::Null);
    line["tool_use_result"] = Value::Null;
    fed.line(line);
    assert_eq!(fed.action(MAIN, "call-1")["task_detached"], true);
}

#[test]
fn a_background_call_whose_structured_result_finished_is_a_success() {
    let mut fed = Fed::new();
    fed.line(background("call-1", "cargo test"));
    fed.line(result("call-1", false, json!({"stdout": "ok"})));
    let start = fed.action(MAIN, "call-1");
    assert_eq!(start["errored"], false);
    assert_eq!(start.get("task_detached"), None);
}

#[test]
fn a_task_started_in_the_background_without_asking_is_not_a_success() {
    for backgrounded in [true, false] {
        let mut fed = Fed::new();
        fed.line(of(bash("call-1", "cargo test"), "agent-1", "call-0"));
        fed.line(
            json!({"type": "system", "subtype": "task_started", "task_id": "task-1",
                "tool_use_id": "call-1", "is_backgrounded": backgrounded}),
        );
        fed.line(of(
            result("call-1", false, Value::Null),
            "agent-1",
            "call-0",
        ));
        let start = fed.action(HELPER, "call-1");
        assert_eq!(start["task_detached"] == true, backgrounded);
        assert_eq!(start.get("errored").is_none(), backgrounded);
    }
}

/// The line as the subagent of this id prints it, with no parent call.
fn of_agent(mut line: Value, agent: &str) -> Value {
    line["agent_id"] = json!(agent);
    line["parent_tool_use_id"] = Value::Null;
    line
}

#[test]
fn a_line_with_only_an_agent_id_belongs_to_that_subagent() {
    let mut fed = Fed::new();
    let events = fed.line(of_agent(bash("call-2", "ls"), "agent-1"));
    assert!(events.iter().all(|(of, _)| of == HELPER));
    assert_eq!(fed.patches(HELPER, "parent_trajectory_id"), [json!(MAIN)]);
    assert!(fed.patches(HELPER, "parent_action_id").is_empty());
    fed.line(of_agent(result("call-2", false, Value::Null), "agent-1"));
    assert_eq!(fed.action(HELPER, "call-2")["errored"], false);
    assert_eq!(fed.action(MAIN, "call-2"), json!({}));
    assert_eq!(fed.unknown(), 0);
}

#[test]
fn a_task_end_of_an_unknown_status_has_no_outcome() {
    let mut fed = Fed::new();
    fed.line(of(prompt(), "agent-1", "call-1"));
    fed.line(notification("agent-1", "call-1", "something_new"));
    assert!(fed.patches(HELPER, "status").is_empty());
    let end = fed.action(MAIN, "agent-1-end");
    assert_eq!(end["name"], "task_end");
    assert_eq!(end.get("errored"), None);
}

#[test]
fn a_notification_without_a_call_goes_to_where_its_task_started() {
    let mut fed = Fed::new();
    fed.line(of(background("call-1", "cargo test"), "agent-1", "call-0"));
    fed.line(of(
        result("call-1", false, json!({"backgroundTaskId": "task-1"})),
        "agent-1",
        "call-0",
    ));
    let mut line = notification("task-1", "call-1", "failed");
    line.as_object_mut().unwrap().remove("tool_use_id");
    fed.line(line);
    assert_eq!(fed.action(HELPER, "task-1-end")["errored"], true);
    assert_eq!(fed.action(MAIN, "task-1-end"), json!({}));
}

#[test]
fn a_notification_without_a_call_ends_no_other_subagent() {
    let mut fed = Fed::new();
    fed.line(of_agent(prompt(), "agent-1"));
    let mut line = notification("task-9", "call-9", "failed");
    line.as_object_mut().unwrap().remove("tool_use_id");
    fed.line(line);
    assert!(fed.patches(HELPER, "status").is_empty());
}

#[test]
fn a_line_without_a_call_does_not_reopen_a_subagent() {
    let mut fed = Fed::new();
    fed.line(of(prompt(), "agent-1", "call-1"));
    fed.line(result("call-1", false, Value::Null));
    fed.line(of_agent(bash("call-2", "ls"), "agent-1"));
    fed.line(run_result(true));
    fed.finish();
    assert_eq!(fed.patches(HELPER, "status"), [json!("completed")]);
}

#[test]
fn the_result_of_the_call_that_resumed_a_subagent_ends_it() {
    let mut fed = Fed::new();
    fed.line(of(prompt(), "agent-1", "call-1"));
    fed.line(result("call-1", false, Value::Null));
    fed.line(of(prompt(), "agent-1", "call-2"));
    fed.line(result("call-2", true, Value::Null));
    assert_eq!(
        fed.patches(HELPER, "status"),
        [json!("completed"), json!("failed")]
    );
}

#[test]
fn a_task_of_a_call_does_not_end_an_ended_subagent_again() {
    let mut fed = Fed::new();
    fed.line(of(prompt(), "agent-1", "call-1"));
    fed.line(result("call-1", false, Value::Null));
    fed.line(notification("task-1", "call-1", "failed"));
    assert_eq!(fed.patches(HELPER, "status"), [json!("completed")]);
}

#[test]
fn a_replayed_line_of_a_subagent_repeats_no_result() {
    let mut fed = Fed::new();
    fed.line(of(bash("call-2", "ls"), "agent-1", "call-1"));
    let mut line = of(result("call-2", false, Value::Null), "agent-1", "call-1");
    line["isReplay"] = json!(true);
    assert!(fed.line(line).is_empty());
}

#[test]
fn a_line_that_says_it_is_no_replay_gives_its_result() {
    let mut fed = Fed::new();
    fed.line(of(bash("call-2", "ls"), "agent-1", "call-1"));
    let mut line = of(result("call-2", false, Value::Null), "agent-1", "call-1");
    line["isReplay"] = json!(false);
    fed.line(line);
    assert_eq!(fed.action(HELPER, "call-2")["errored"], false);
}

#[test]
fn a_replayed_line_neither_starts_nor_resumes_a_subagent() {
    let mut fed = Fed::new();
    let replayed = |agent, call| {
        let mut line = of(result("call-9", false, Value::Null), agent, call);
        line["isReplay"] = json!(true);
        line
    };
    assert!(fed.line(replayed("agent-1", "call-1")).is_empty());
    fed.line(of(prompt(), "agent-1", "call-1"));
    fed.line(result("call-1", false, Value::Null));
    assert!(fed.line(replayed("agent-1", "call-2")).is_empty());
    fed.finish();
    assert_eq!(fed.patches(HELPER, "status"), [json!("completed")]);
}

#[test]
fn a_secret_in_the_id_of_a_subagent_or_task_is_masked() {
    let secret = ["ghp_", "hidden0123456789abcdef"].concat();
    let mut fed = Fed::new();
    fed.line(of(prompt(), &secret, "call-1"));
    fed.line(notification(&secret, "call-1", "completed"));
    assert!(fed.all().contains("task_end"));
    assert!(!fed.all().contains("hidden0123"));
}

#[test]
fn a_secret_in_the_type_of_a_subagent_is_masked() {
    let secret = ["ghp_", "hidden0123456789abcdef"].concat();
    let mut fed = Fed::new();
    let mut line = of(prompt(), "agent-1", "call-1");
    line["subagent_type"] = json!(secret);
    fed.line(line);
    assert_eq!(
        fed.patches(HELPER, "agent"),
        [json!({"name": "[REDACTED]"})]
    );
}

#[test]
fn a_notification_finds_a_call_whose_id_is_masked() {
    let secret = ["ghp_", "hidden0123456789abcdef"].concat();
    let mut fed = Fed::new();
    let mut line = of(bash("call-2", "ls"), "agent-1", &secret);
    line.as_object_mut().unwrap().remove("agent_id");
    fed.line(line);
    let helper = fed.events.last().unwrap().0.clone();
    assert_ne!(helper, MAIN);
    // The end of a task of the call ends the subagent that works for it.
    fed.line(notification("task-1", &secret, "failed"));
    assert_eq!(fed.patches(&helper, "status"), [json!("failed")]);
    // The end of a task that a subagent's call started is in its trajectory.
    let nested = ["ghp_", "hidden9876543210fedcba"].concat();
    fed.line(of(bash(&nested, "ls"), "agent-2", "call-3"));
    fed.line(notification("task-2", &nested, "failed"));
    assert_eq!(fed.action("fix-1/agent-2", "task-2-end")["errored"], true);
    assert!(!fed.all().contains("hidden"), "{}", fed.all());
}

/// A `Monitor` call always goes on after its result.
#[test]
fn a_monitor_of_a_subagent_is_not_a_success() {
    let mut fed = Fed::new();
    let monitor = call("call-1", "Monitor", json!({"command": "tail -f log"}));
    fed.line(of(monitor, "agent-1", "call-0"));
    fed.line(json!({"type": "system", "subtype": "task_started",
        "task_id": "task-1", "tool_use_id": "call-1"}));
    fed.line(of(
        result("call-1", false, Value::Null),
        "agent-1",
        "call-0",
    ));
    let start = fed.action(HELPER, "call-1");
    assert_eq!(start["task_detached"], true);
    assert_eq!(start["task_id"], "task-1");
    assert_eq!(start.get("errored"), None);
}

#[test]
fn a_task_that_ends_again_is_the_youngest_of_those_remembered() {
    let mut fed = Fed::new();
    for number in 0..1000 {
        fed.line(notification(&format!("task-{number}"), "call-1", "failed"));
    }
    fed.line(notification("task-0", "call-1", "failed"));
    fed.line(notification("task-1000", "call-1", "failed"));
    let third = fed.line(notification("task-0", "call-1", "failed"));
    assert_eq!(third[0].1["action"]["action_id"], "task-0-end-3");
}
