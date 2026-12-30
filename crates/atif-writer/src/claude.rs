//! The [messages of Claude Code](https://code.claude.com/docs/en/agent-sdk/typescript),
//! one JSON object on each line, as events of a log. A state machine: it reads
//! no file and no clock.

use std::collections::{HashMap, VecDeque};

use harbormaster_atif::{
    Action, Agent, Canonical, Environment, Event, FilePath, FinalMetrics, Mcp, Model, NAMESPACE,
    Outcome, OwnFields, Part, ShellCommand, Step, Trajectory, canonical_time, has_more_values,
    left_out,
};
use serde_json::{Map, Value, json};

use crate::keep_text::{
    ARGUMENT, COMMAND, Limit, OUTPUT, SAID, WHOLE, argument, keep, mark, name as short, omitted,
};

/// The most JSON values of one line that are parsed: far over what a result
/// holds, and few enough that the line takes little memory.
const MAX_VALUES: usize = 500_000;
/// The most calls without a result that are remembered.
const MAX_CALLS: usize = 1000;
/// The most arguments of a call that are kept, beside its command and paths.
const MAX_ARGUMENTS: usize = 20;

/// Message types that say nothing that goes into a log.
const SILENT: [&str; 7] = [
    "rate_limit_event",
    "stream_event",
    "tool_progress",
    "tool_use_summary",
    "auth_status",
    "prompt_suggestion",
    "conversation_reset",
];

/// The same for the subtypes of `system` messages, `init` apart.
const SILENT_SYSTEM: [&str; 30] = [
    "status",
    "compact_boundary",
    "local_command_output",
    "hook_started",
    "hook_progress",
    "hook_response",
    "plugin_install",
    "task_notification",
    "task_started",
    "task_progress",
    "task_updated",
    "task_summary",
    "post_turn_summary",
    "background_tasks_changed",
    "thinking_tokens",
    "session_state_changed",
    "worker_shutting_down",
    "commands_changed",
    "notification",
    "files_persisted",
    "memory_recall",
    "elicitation_complete",
    "permission_denied",
    "api_retry",
    "control_request_progress",
    "model_refusal_fallback",
    "model_refusal_no_fallback",
    "mirror_error",
    "informational",
    "session_writes_lost",
];

/// What a run is known by.
#[derive(Debug)]
pub struct Run {
    /// The id of the main trajectory.
    pub id: String,
    /// Empty if not known.
    pub session: String,
    /// The task that woke the run.
    pub task: Option<String>,
}

/// What an event holds, before it has an id and a time.
enum Payload {
    Step(Step, Option<String>),
    Action(Box<Action>, Option<String>),
    Trajectory(Box<Trajectory>),
}

/// The name of each call that has no result yet, the oldest forgotten first.
#[derive(Default)]
struct Calls {
    names: HashMap<String, String>,
    by_age: VecDeque<String>,
}

impl Calls {
    fn put(&mut self, id: String, name: String) {
        if self.names.insert(id.clone(), name).is_none() {
            self.by_age.push_back(id);
        }
        while self.by_age.len() > MAX_CALLS {
            if let Some(oldest) = self.by_age.pop_front() {
                self.names.remove(&oldest);
            }
        }
    }

    fn take(&mut self, id: &str) -> Option<String> {
        let name = self.names.remove(id)?;
        self.by_age.retain(|open| open != id);
        Some(name)
    }
}

/// Turns the lines of one stream into the events of its main trajectory.
/// Lines of subagents are only counted.
pub struct Translator {
    run: Run,
    /// Of the last event.
    time: Option<String>,
    begun: bool,
    /// Whether the agent has been written.
    described: bool,
    calls: Calls,
    usage: Option<FinalMetrics>,
    cost: Option<f64>,
    failed: Option<bool>,
    cut: u64,
    unreadable: u64,
    unknown: u64,
    replaced: u64,
}

impl Translator {
    pub fn new(run: Run) -> Self {
        Self {
            run,
            time: None,
            begun: false,
            described: false,
            calls: Calls::default(),
            usage: None,
            cost: None,
            failed: None,
            cut: 0,
            unreadable: 0,
            unknown: 0,
            replaced: 0,
        }
    }

    pub fn trajectory_id(&self) -> &str {
        &self.run.id
    }

    /// The events of the line that starts at byte `at`. `fallback` is the time
    /// of an event if neither its line nor an event before it has one.
    pub fn line(&mut self, bytes: &[u8], at: u64, fallback: &str) -> Vec<Event> {
        if bytes.trim_ascii().is_empty() {
            return Vec::new();
        }
        let Some(line) = object(bytes) else {
            return self.unread(at, fallback);
        };
        let payloads = self.payloads(&line);
        let init = text(&line, "type") == Some("system") && text(&line, "subtype") == Some("init");
        let mut events = Vec::new();
        if !self.begun && (init || !payloads.is_empty()) {
            let agent = init.then_some(&line);
            events.push(self.begin(agent, time_of(&line), fallback));
        }
        self.stamped(payloads, at, time_of(&line), fallback, &mut events);
        events
    }

    /// The events of a line that was not taken in for its length.
    pub fn too_long(&mut self, at: u64, fallback: &str) -> Vec<Event> {
        self.unread(at, fallback)
    }

    /// A line that is not read, for its length or because it is no JSON object.
    fn unread(&mut self, at: u64, fallback: &str) -> Vec<Event> {
        let mut events = Vec::new();
        if !self.begun {
            events.push(self.begin(None, None, fallback));
        }
        self.unreadable += 1;
        let patch = Trajectory {
            extensions: self.own(),
            ..Trajectory::default()
        };
        let payloads = vec![Payload::Trajectory(Box::new(patch))];
        self.stamped(payloads, at, None, fallback, &mut events);
        events
    }

    /// The last events. Without an `outcome` the last result says how the run
    /// ended, and without a result nothing did.
    pub fn finish(&mut self, outcome: Option<Outcome>, cut: bool, fallback: &str) -> Vec<Event> {
        let mut events = Vec::new();
        if !self.begun {
            events.push(self.begin(None, None, fallback));
        }
        self.cut += u64::from(cut);
        let outcome = outcome.unwrap_or(match self.failed {
            Some(false) => Outcome::Completed,
            Some(true) => Outcome::Failed,
            None => Outcome::Lost,
        });
        let patch = Trajectory {
            status: json!(outcome).as_str().map(str::to_owned),
            final_metrics: self.usage.take(),
            extensions: self.own(),
            ..Trajectory::default()
        };
        let payload = Payload::Trajectory(Box::new(patch));
        events.push(self.event("end".to_owned(), payload, None, fallback));
        events
    }

    fn own(&self) -> Map<String, Value> {
        OwnFields {
            run_id: self.run.id.clone(),
            session: self.run.session.clone(),
            task: self.run.task.clone(),
            cost_usd: self.cost,
            cut: self.cut,
            unreadable: self.unreadable,
            unknown: self.unknown,
            replaced: self.replaced,
        }
        .extensions()
    }

    fn begin(&mut self, init: Option<&Value>, time: Option<String>, fallback: &str) -> Event {
        self.begun = true;
        let mut patch = init.map(|line| self.agent(line)).unwrap_or_default();
        patch.extensions = self.own();
        let payload = Payload::Trajectory(Box::new(patch));
        self.event("begin".to_owned(), payload, time, fallback)
    }

    fn agent(&mut self, init: &Value) -> Trajectory {
        self.described = true;
        let known = |key| text(init, key).map(short);
        Trajectory {
            agent: Some(Agent {
                name: Some("claude-code".to_owned()),
                version: known("claude_code_version"),
                model: known("model").map(|name| Model { name: Some(name) }),
            }),
            environments: known("cwd")
                .map(|cwd| Environment { cwd: Some(cwd) })
                .into_iter()
                .collect(),
            ..Trajectory::default()
        }
    }

    /// Gives the events of one line their ids: `b<at>#1`, `b<at>#2` and so on,
    /// and the bare `b<at>` last.
    fn stamped(
        &mut self,
        payloads: Vec<Payload>,
        at: u64,
        time: Option<String>,
        fallback: &str,
        events: &mut Vec<Event>,
    ) {
        let count = payloads.len();
        for (number, payload) in (1..).zip(payloads) {
            let id = if number < count {
                format!("b{at}#{number}")
            } else {
                format!("b{at}")
            };
            events.push(self.event(id, payload, time.clone(), fallback));
        }
    }

    fn event(
        &mut self,
        id: String,
        payload: Payload,
        own: Option<String>,
        fallback: &str,
    ) -> Event {
        // Times in the one form compare as text.
        let time = match (&own, &self.time) {
            (Some(own), Some(last)) => own.max(last).clone(),
            (Some(own), None) => own.clone(),
            (None, Some(last)) => last.clone(),
            (None, None) => fallback.to_owned(),
        };
        let mut event = Event {
            event_id: Some(id),
            timestamp: Some(time.clone()),
            ..Event::default()
        };
        if own.as_ref() != Some(&time) {
            let estimated = json!({"time_estimated": true});
            event.extensions.insert(NAMESPACE.to_owned(), estimated);
        }
        self.time = Some(time);
        match payload {
            Payload::Step(step, response) => {
                (event.step, event.response_id) = (Some(step), response);
            }
            Payload::Action(action, response) => {
                (event.action, event.response_id) = (Some(*action), response);
            }
            Payload::Trajectory(patch) => event.trajectory = Some(*patch),
        }
        event
    }

    fn payloads(&mut self, line: &Value) -> Vec<Payload> {
        let kind = text(line, "type").unwrap_or_default();
        if matches!(kind, "assistant" | "user") {
            let given = |key| line.get(key).is_some_and(|value| !value.is_null());
            if given("parent_tool_use_id") || given("agent_id") {
                self.unknown += 1;
                return Vec::new();
            }
            let replaces = |value: &Value| value.as_array().is_none_or(|ids| !ids.is_empty());
            if given("supersedes") && replaces(&line["supersedes"]) {
                self.replaced += 1;
                return Vec::new();
            }
        }
        match kind {
            "assistant" => self.said(line),
            "user" => self.results(line),
            "result" => {
                self.totals(line);
                Vec::new()
            }
            "system" => match text(line, "subtype") {
                Some("init") if self.begun && !self.described => {
                    let mut patch = self.agent(line);
                    patch.extensions = self.own();
                    vec![Payload::Trajectory(Box::new(patch))]
                }
                Some(subtype) if subtype == "init" || SILENT_SYSTEM.contains(&subtype) => {
                    Vec::new()
                }
                _ => {
                    self.unknown += 1;
                    Vec::new()
                }
            },
            _ => {
                if !SILENT.contains(&kind) {
                    self.unknown += 1;
                }
                Vec::new()
            }
        }
    }

    /// The text and tool calls of the agent. Thinking gives nothing.
    fn said(&mut self, line: &Value) -> Vec<Payload> {
        let response = line["message"]["id"].as_str().map(short);
        let mut payloads = Vec::new();
        for block in blocks(line) {
            match text(block, "type") {
                Some("text") => {
                    let said = text(block, "text").unwrap_or_default();
                    if !said.is_empty() {
                        let step = Step {
                            source: Some("agent".to_owned()),
                            content: vec![part(said, SAID)],
                            ..Step::default()
                        };
                        payloads.push(Payload::Step(step, response.clone()));
                    }
                }
                Some("tool_use") => match self.call(block) {
                    Some(action) => {
                        payloads.push(Payload::Action(Box::new(action), response.clone()));
                    }
                    None => self.unknown += 1,
                },
                Some("thinking" | "redacted_thinking") => {}
                _ => self.unknown += 1,
            }
        }
        payloads
    }

    fn call(&mut self, block: &Value) -> Option<Action> {
        let id = short(text(block, "id")?);
        let tool = text(block, "name").unwrap_or_default();
        self.calls.put(id.clone(), short(tool));
        let mut action = Action {
            action_id: Some(id),
            name: Some(short(tool)),
            ..Action::default()
        };
        let mut canonical = Canonical {
            mcp: mcp(tool),
            ..Canonical::default()
        };
        if let Some(input) = block.get("input").and_then(Value::as_object) {
            arguments(tool, input, &mut action, &mut canonical);
        }
        action.canonical = (canonical != Canonical::default()).then_some(canonical);
        Some(action)
    }

    fn results(&mut self, line: &Value) -> Vec<Payload> {
        // A replayed message repeats results that were read before.
        if line["isReplay"] == true {
            return Vec::new();
        }
        let results: Vec<&Value> = blocks(line)
            .filter(|block| text(block, "type") == Some("tool_result"))
            .collect();
        // The structured result is one for the message.
        let structured = line.get("tool_use_result").filter(|_| results.len() == 1);
        let mut payloads = Vec::new();
        for block in results {
            let Some(id) = text(block, "tool_use_id").map(short) else {
                self.unknown += 1;
                continue;
            };
            let tool = self.calls.take(&id).unwrap_or_default();
            let failed = block["is_error"] == true;
            let mut action = Action {
                action_id: Some(id),
                ..Action::default()
            };
            match structured.filter(|result| !failed && detached(&tool, result)) {
                Some(result) => {
                    action.task_detached = Some(true);
                    action.task_id = ["backgroundTaskId", "taskId", "agentId"]
                        .iter()
                        .find_map(|key| text(result, key))
                        .map(short);
                }
                None => action.errored = Some(failed),
            }
            output(&block["content"], failed || is_shell(&tool), &mut action);
            payloads.push(Payload::Action(Box::new(action), None));
        }
        payloads
    }

    /// Sums what a result message reports.
    fn totals(&mut self, line: &Value) {
        self.failed = Some(line["is_error"] == true);
        if let Some(cost) = line["total_cost_usd"].as_f64().filter(|&cost| cost != 0.0) {
            self.cost = Some(cost);
        }
        let Some(usage) = line.get("usage").filter(|usage| usage.is_object()) else {
            return;
        };
        let count = |key| usage[key].as_u64().unwrap_or(0);
        let (read, written) = (
            count("cache_read_input_tokens"),
            count("cache_creation_input_tokens"),
        );
        let all = self.usage.get_or_insert_default();
        let add = |total: &mut Option<u64>, more: u64| {
            *total = Some(total.unwrap_or(0).saturating_add(more));
        };
        let input = count("input_tokens")
            .saturating_add(read)
            .saturating_add(written);
        add(&mut all.total_input_tokens, input);
        add(&mut all.total_output_tokens, count("output_tokens"));
        add(&mut all.total_cache_read_tokens, read);
        add(&mut all.total_cache_write_tokens, written);
    }
}

/// The line as a JSON object of no more values than are parsed.
fn object(bytes: &[u8]) -> Option<Value> {
    if has_more_values(bytes, MAX_VALUES) {
        return None;
    }
    serde_json::from_slice(bytes).ok().filter(Value::is_object)
}

/// Whether a line without its end lacks a part. A blank one says nothing, and
/// one of too many values is not parsed, so it counts as unreadable.
pub(crate) fn is_part(bytes: &[u8]) -> bool {
    !bytes.trim_ascii().is_empty() && !has_more_values(bytes, MAX_VALUES) && object(bytes).is_none()
}

/// The time that a line gives itself.
pub(crate) fn own_time(bytes: &[u8]) -> Option<String> {
    time_of(&object(bytes)?)
}

fn time_of(line: &Value) -> Option<String> {
    canonical_time(text(line, "timestamp")?)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn blocks(line: &Value) -> impl Iterator<Item = &Value> {
    line["message"]["content"].as_array().into_iter().flatten()
}

fn part(said: &str, limit: Limit) -> Part {
    let (text, changed) = keep(said, limit);
    let mut part = Part {
        text: Some(text),
        ..Part::default()
    };
    mark(&mut part.modified_fields, "text", changed);
    part
}

/// The tools whose argument `command` is a shell command.
fn takes_command(tool: &str) -> bool {
    is_shell(tool) || tool == "Monitor"
}

/// The tools whose result is the output of a shell command.
fn is_shell(tool: &str) -> bool {
    matches!(tool, "Bash" | "PowerShell")
}

/// Arguments that hold a file's content or a prompt, of which only the size
/// is kept.
fn is_left_out(tool: &str, key: &str) -> bool {
    key == "prompt"
        || matches!(
            (tool, key),
            ("Write", "content")
                | ("Edit" | "MultiEdit", "old_string" | "new_string" | "edits")
                | ("NotebookEdit", "new_source")
                | ("SendMessage", "message")
                | ("Workflow", "script")
        )
}

fn mcp(tool: &str) -> Option<Mcp> {
    let (server, tool) = tool.strip_prefix("mcp__")?.split_once("__")?;
    Some(Mcp {
        server_name: Some(short(server)),
        tool_name: Some(short(tool)),
    })
}

fn arguments(
    tool: &str,
    input: &Map<String, Value>,
    action: &mut Action,
    canonical: &mut Canonical,
) {
    let marks = &mut action.modified_fields;
    let mut kept = Map::new();
    let (mut others, mut more) = (0, 0);
    for (key, value) in input {
        let (safe, changed_key) = keep(key, ARGUMENT);
        let safe = unused(&kept, safe);
        let field = format!("arguments.{safe}");
        let path = matches!(key.as_str(), "file_path" | "notebook_path" | "path");
        let (value, changed) = match value.as_str() {
            _ if is_left_out(tool, key) => ("".into(), Some(omitted(value))),
            Some(command) if key == "command" && takes_command(tool) => {
                let (command, changed) = keep(command, COMMAND);
                if is_shell(tool) {
                    canonical.shell_command = Some(ShellCommand {
                        command: Some(command.clone()),
                        exit_code: None,
                    });
                    mark(marks, "canonical.shell_command.command", changed.clone());
                }
                (command.into(), changed)
            }
            Some(at) if path => {
                let (at, changed) = keep(at, WHOLE);
                let operation = match tool {
                    "Edit" | "MultiEdit" | "NotebookEdit" => Some("edit".to_owned()),
                    _ => None,
                };
                if operation.is_some() || tool == "Write" {
                    canonical.file_write = Some(FilePath {
                        path: Some(at.clone()),
                        operation,
                    });
                    mark(marks, "canonical.file_write.path", changed.clone());
                }
                (at.into(), changed)
            }
            _ if others == MAX_ARGUMENTS => {
                more += value.to_string().len() as u64;
                continue;
            }
            _ => {
                others += 1;
                argument(key, value)
            }
        };
        mark(marks, field, changed.or(changed_key));
        kept.insert(safe, value);
    }
    mark(marks, "arguments", (more > 0).then(|| left_out(more)));
    action.arguments = Some(kept);
}

/// The name, numbered if masking or cutting made it the same as one before.
fn unused(kept: &Map<String, Value>, name: String) -> String {
    if !kept.contains_key(&name) {
        return name;
    }
    let mut number = 2_u64;
    loop {
        let numbered = format!("{name}#{number}");
        if !kept.contains_key(&numbered) {
            return numbered;
        }
        number += 1;
    }
}

/// Whether a result only says that the work has started.
fn detached(tool: &str, result: &Value) -> bool {
    text(result, "backgroundTaskId").is_some()
        || result["detachedToolCall"] == true
        || matches!(
            text(result, "status"),
            Some("async_launched" | "remote_launched")
        )
        || (tool == "Monitor" && text(result, "taskId").is_some())
}

/// The output of a result. It is `kept` for a shell command and for a call
/// that failed; of any other only the size is.
fn output(content: &Value, kept: bool, action: &mut Action) {
    let mut texts = Vec::new();
    let mut others: u64 = 0;
    match content {
        Value::String(text) => texts.push(text.as_str()),
        Value::Array(blocks) => {
            for block in blocks {
                match text(block, "text") {
                    Some(text) => texts.push(text),
                    None => others += block.to_string().len() as u64,
                }
            }
        }
        _ => {}
    }
    if kept {
        if !texts.is_empty() {
            action.output = vec![part(&texts.join("\n"), OUTPUT)];
        }
        let others = (others > 0).then(|| left_out(others));
        mark(&mut action.modified_fields, "output", others);
    } else {
        let bytes = texts.iter().map(|text| text.len() as u64).sum::<u64>() + others;
        if bytes > 0 {
            let mut part = Part {
                text: Some(String::new()),
                ..Part::default()
            };
            mark(&mut part.modified_fields, "text", Some(left_out(bytes)));
            action.output = vec![part];
        }
    }
}
