//! The [messages of Claude Code](https://code.claude.com/docs/en/agent-sdk/typescript),
//! one JSON object on each line, as events of a log. A state machine: it reads
//! no file and no clock.

use harbormaster_atif::{
    Action, Agent, Canonical, Environment, Event, FilePath, FinalMetrics, Mcp, Model, NAMESPACE,
    Outcome, OwnFields, Part, ShellCommand, Step, Trajectory, canonical_time, has_more_values,
    left_out,
};
use serde_json::{Map, Value, json};

use crate::keep_text::{
    ARGUMENT, COMMAND, Limit, OUTPUT, SAID, WHOLE, argument, keep, mark, name as short, omitted,
    with_name,
};
use crate::subagents::{Bounded, Subagents, status};

/// The most JSON values of one line that are parsed: far over what a result
/// holds, and few enough that the line takes little memory.
const MAX_VALUES: usize = 500_000;
/// The longest line of a stream that is read.
pub(crate) const MAX_LINE: usize = 8 << 20;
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
const SILENT_SYSTEM: [&str; 29] = [
    "status",
    "compact_boundary",
    "local_command_output",
    "hook_started",
    "hook_progress",
    "hook_response",
    "plugin_install",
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

/// A call that has no result yet.
#[derive(Default)]
struct Call {
    name: String,
    /// Whether its work goes on in the background.
    background: bool,
    /// The background task that was started for it.
    task: Option<String>,
}

/// A task that runs, or ran, beside the agent that started it.
struct Task {
    trajectory: String,
    ends: u64,
}

/// Turns the lines of one stream into the events of its trajectories: the
/// main one, and one for each subagent.
pub struct Translator {
    run: Run,
    /// Of the last event.
    time: Option<String>,
    /// Whether the stream is read while it grows.
    live: bool,
    begun: bool,
    /// Whether the agent has been written.
    described: bool,
    calls: Bounded<Call>,
    /// The trajectory of each call that a subagent made, also after its result.
    callers: Bounded<String>,
    tasks: Bounded<Task>,
    subagents: Subagents,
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
            live: false,
            begun: false,
            described: false,
            calls: Bounded::default(),
            callers: Bounded::default(),
            tasks: Bounded::default(),
            subagents: Subagents::default(),
            usage: None,
            cost: None,
            failed: None,
            cut: 0,
            unreadable: 0,
            unknown: 0,
            replaced: 0,
        }
    }

    /// For a stream that is read while it grows: an event of a line without a
    /// time takes `fallback`, the moment of reading. No event is earlier than
    /// `not_before`, the time of the last event that is already in the log.
    #[cfg(unix)]
    pub(crate) fn follow(&mut self, not_before: Option<String>) {
        self.live = true;
        self.time = not_before;
    }

    /// The event that says that the log is full and lacks what would follow.
    #[cfg(unix)]
    pub(crate) fn limit(&mut self, fallback: &str) -> (String, Event) {
        self.cut += 1;
        let patch = Trajectory {
            extensions: self.own(),
            ..Trajectory::default()
        };
        let payload = Payload::Trajectory(Box::new(patch));
        let event = self.event("cut".to_owned(), payload, None, fallback);
        (self.run.id.clone(), event)
    }

    /// Gives an `end` that was built before the log was full the counts of
    /// now.
    #[cfg(unix)]
    pub(crate) fn recount(&self, end: &mut Event) {
        if let Some(patch) = &mut end.trajectory {
            patch.extensions = self.own();
        }
    }

    pub fn trajectory_id(&self) -> &str {
        &self.run.id
    }

    /// The events of the line that starts at byte `at`, each with the id of its
    /// trajectory. `fallback` is the time of an event if neither its line nor
    /// an event before it has one.
    pub fn line(&mut self, bytes: &[u8], at: u64, fallback: &str) -> Vec<(String, Event)> {
        if bytes.len() > MAX_LINE {
            return self.unread(at, fallback);
        }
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
    pub fn too_long(&mut self, at: u64, fallback: &str) -> Vec<(String, Event)> {
        self.unread(at, fallback)
    }

    /// A line that is not read, for its length or because it is no JSON object.
    fn unread(&mut self, at: u64, fallback: &str) -> Vec<(String, Event)> {
        let mut events = Vec::new();
        if !self.begun {
            events.push(self.begin(None, None, fallback));
        }
        self.unreadable += 1;
        let patch = Trajectory {
            extensions: self.own(),
            ..Trajectory::default()
        };
        let payloads = vec![self.main(Payload::Trajectory(Box::new(patch)))];
        self.stamped(payloads, at, None, fallback, &mut events);
        events
    }

    /// The last events. Without an `outcome` the last result says how the run
    /// ended, and without a result nothing did.
    pub fn finish(
        &mut self,
        outcome: Option<Outcome>,
        cut: bool,
        fallback: &str,
    ) -> Vec<(String, Event)> {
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
        for id in self.subagents.open() {
            let (trajectory, payload) = self.ended(&id, outcome);
            let event = self.event("end".to_owned(), payload, None, fallback);
            events.push((trajectory, event));
        }
        let patch = Trajectory {
            status: Some(status(outcome).to_owned()),
            final_metrics: self.usage.take(),
            extensions: self.own(),
            ..Trajectory::default()
        };
        let payload = Payload::Trajectory(Box::new(patch));
        let end = self.event("end".to_owned(), payload, None, fallback);
        events.push((self.run.id.clone(), end));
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

    fn main(&self, payload: Payload) -> (String, Payload) {
        (self.run.id.clone(), payload)
    }

    fn subagent_trajectory(&self, id: &str) -> String {
        format!("{}/{id}", self.run.id)
    }

    /// The status of a subagent's trajectory.
    fn ended(&self, id: &str, outcome: Outcome) -> (String, Payload) {
        let patch = Trajectory {
            status: Some(status(outcome).to_owned()),
            ..Trajectory::default()
        };
        let payload = Payload::Trajectory(Box::new(patch));
        (self.subagent_trajectory(id), payload)
    }

    /// The trajectory of a call: the main one unless a subagent made it.
    fn caller(&self, call: Option<&str>) -> String {
        let subagent = call.and_then(|call| self.callers.get(call));
        subagent.unwrap_or(&self.run.id).clone()
    }

    fn begin(
        &mut self,
        init: Option<&Value>,
        time: Option<String>,
        fallback: &str,
    ) -> (String, Event) {
        self.begun = true;
        let mut patch = init.map(|line| self.agent(line)).unwrap_or_default();
        patch.extensions = self.own();
        let payload = Payload::Trajectory(Box::new(patch));
        let event = self.event("begin".to_owned(), payload, time, fallback);
        (self.run.id.clone(), event)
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
        payloads: Vec<(String, Payload)>,
        at: u64,
        time: Option<String>,
        fallback: &str,
        events: &mut Vec<(String, Event)>,
    ) {
        let count = payloads.len();
        for (number, (trajectory, payload)) in (1..).zip(payloads) {
            let id = if number < count {
                format!("b{at}#{number}")
            } else {
                format!("b{at}")
            };
            let event = self.event(id, payload, time.clone(), fallback);
            events.push((trajectory, event));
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
            (None, Some(last)) if self.live => fallback.max(last).to_owned(),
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

    fn payloads(&mut self, line: &Value) -> Vec<(String, Payload)> {
        let kind = text(line, "type").unwrap_or_default();
        match kind {
            "assistant" | "user" => self.message(kind, line),
            "result" => {
                self.totals(line);
                Vec::new()
            }
            "system" => match text(line, "subtype") {
                Some("init") if self.begun && !self.described => {
                    let mut patch = self.agent(line);
                    patch.extensions = self.own();
                    vec![self.main(Payload::Trajectory(Box::new(patch)))]
                }
                Some("task_started") => {
                    self.started(line);
                    Vec::new()
                }
                Some("task_notification") => self.notified(line),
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

    /// A message of the main agent or of a subagent.
    fn message(&mut self, kind: &str, line: &Value) -> Vec<(String, Payload)> {
        let given = |key| line.get(key).is_some_and(|value| !value.is_null());
        let replaces = |value: &Value| value.as_array().is_none_or(|ids| !ids.is_empty());
        if given("supersedes") && replaces(&line["supersedes"]) {
            self.replaced += 1;
            return Vec::new();
        }
        // A replayed message repeats results that were read before.
        if kind == "user" && line["isReplay"] == true {
            return Vec::new();
        }
        let mut payloads = Vec::new();
        let mut trajectory = self.run.id.clone();
        if given("parent_tool_use_id") || given("agent_id") {
            let call = text(line, "parent_tool_use_id").map(short);
            let id = text(line, "agent_id").map(short).or_else(|| call.clone());
            let known = id.and_then(|id| {
                let first = self.subagents.line(&id, call.as_deref())?;
                Some((id, first))
            });
            let Some((id, first)) = known else {
                self.unknown += 1;
                return Vec::new();
            };
            trajectory = self.subagent_trajectory(&id);
            if first {
                let patch = self.helper(line, call);
                let payload = Payload::Trajectory(Box::new(patch));
                payloads.push((trajectory.clone(), payload));
            }
        }
        if kind == "assistant" {
            let said = self.said(line, &trajectory);
            payloads.extend(said.into_iter().map(|said| (trajectory.clone(), said)));
        } else {
            payloads.extend(self.results(line, &trajectory));
        }
        payloads
    }

    /// What the first event of a subagent's trajectory says of it.
    fn helper(&self, line: &Value, call: Option<String>) -> Trajectory {
        let name = text(line, "subagent_type").map_or_else(|| "subagent".to_owned(), short);
        Trajectory {
            parent_trajectory_id: Some(self.caller(call.as_deref())),
            parent_action_id: call,
            parent_reason: Some("subagent".to_owned()),
            agent: Some(Agent {
                name: Some(name),
                ..Agent::default()
            }),
            ..Trajectory::default()
        }
    }

    fn started(&mut self, line: &Value) {
        let call = text(line, "tool_use_id").map(short);
        if let Some(call) = call.and_then(|call| self.calls.get_mut(&call)) {
            call.task = text(line, "task_id").map(short);
            call.background |= line["is_backgrounded"] == true;
        }
    }

    /// The end of a background task: an action of its own in the trajectory
    /// that started it, and the end of its subagent if it is one.
    fn notified(&mut self, line: &Value) -> Vec<(String, Payload)> {
        let Some(task) = text(line, "task_id").map(short) else {
            return Vec::new();
        };
        let call = text(line, "tool_use_id").map(short);
        let (errored, outcome) = match text(line, "status") {
            Some("completed") => (Some(false), Some(Outcome::Completed)),
            Some("failed") => (Some(true), Some(Outcome::Failed)),
            Some("stopped") => (None, Some(Outcome::Cancelled)),
            _ => (None, None),
        };
        let mut payloads = Vec::new();
        if let Some(outcome) = outcome {
            for id in self.subagents.end_of_task(&task, call.as_deref()) {
                payloads.push(self.ended(&id, outcome));
            }
        }
        let (trajectory, ends) = match self.tasks.get(&task) {
            Some(known) => (known.trajectory.clone(), known.ends + 1),
            None => (self.caller(call.as_deref()), 1),
        };
        // A task that is resumed ends more than once.
        let id = match ends {
            1 => format!("{task}-end"),
            _ => format!("{task}-end-{ends}"),
        };
        let known = Task {
            trajectory: trajectory.clone(),
            ends,
        };
        self.tasks.put(task.clone(), known);
        let action = Action {
            action_id: Some(id),
            name: Some("task_end".to_owned()),
            task_id: Some(task),
            errored,
            ..Action::default()
        };
        payloads.push((trajectory, Payload::Action(Box::new(action), None)));
        payloads
    }

    /// The text and tool calls of the agent. Thinking gives nothing.
    fn said(&mut self, line: &Value, trajectory: &str) -> Vec<Payload> {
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
                Some("tool_use") => match self.call(block, trajectory) {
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

    fn call(&mut self, block: &Value, trajectory: &str) -> Option<Action> {
        let id = short(text(block, "id")?);
        let tool = text(block, "name").unwrap_or_default();
        let call = Call {
            name: short(tool),
            // A `Monitor` call always goes on after its result.
            background: tool == "Monitor" || block["input"]["run_in_background"] == true,
            task: None,
        };
        self.calls.put(id.clone(), call);
        if trajectory != self.run.id {
            self.callers.put(id.clone(), trajectory.to_owned());
        }
        let mut action = Action {
            action_id: Some(id),
            name: Some(tool_name(tool)),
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

    fn results(&mut self, line: &Value, trajectory: &str) -> Vec<(String, Payload)> {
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
            let call = self.calls.take(&id).unwrap_or_default();
            let failed = block["is_error"] == true;
            let started = structured.filter(|result| !failed && detached(&call.name, result));
            // A subagent's lines carry no structured result: there only the
            // call and `task_started` say that its work goes on.
            let unsaid = !failed && structured.is_none_or(Value::is_null) && call.background;
            let mut action = Action {
                action_id: Some(id.clone()),
                ..Action::default()
            };
            if started.is_some() || unsaid {
                action.task_detached = Some(true);
                let named = started.and_then(|result| {
                    ["backgroundTaskId", "taskId", "agentId"]
                        .iter()
                        .find_map(|key| text(result, key))
                });
                action.task_id = named.map(short).or(call.task);
                if let Some(task) = &action.task_id {
                    let ends = self.tasks.get(task).map_or(0, |known| known.ends);
                    let known = Task {
                        trajectory: trajectory.to_owned(),
                        ends,
                    };
                    self.tasks.put(task.clone(), known);
                }
            } else {
                action.errored = Some(failed);
                let outcome = if failed {
                    Outcome::Failed
                } else {
                    Outcome::Completed
                };
                for subagent in self.subagents.end_of_call(&id) {
                    payloads.push(self.ended(&subagent, outcome));
                }
            }
            let kept = failed || is_shell(&call.name);
            output(&block["content"], kept, &mut action);
            let payload = Payload::Action(Box::new(action), None);
            payloads.push((trajectory.to_owned(), payload));
        }
        payloads
    }

    /// Sums what a result message reports.
    fn totals(&mut self, line: &Value) {
        // Either of the two can be the only sign of it.
        let error = text(line, "subtype").is_some_and(|subtype| subtype.starts_with("error"));
        self.failed = Some(line["is_error"] == true || error);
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
    !bytes.trim_ascii().is_empty()
        && !has_more_values(bytes, MAX_VALUES)
        && serde_json::from_slice::<Value>(bytes).is_err()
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

/// The name of an MCP tool is also masked part by part: a secret is known only
/// at the start of a word.
fn tool_name(tool: &str) -> String {
    match mcp(tool) {
        Some(Mcp {
            server_name: Some(server),
            tool_name: Some(tool),
        }) => short(&format!("mcp__{server}__{tool}")),
        _ => short(tool),
    }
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
        mark(marks, field, with_name(changed, changed_key));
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
