use std::hash::{BuildHasher, RandomState};

use harbormaster_atif::{Action, Canonical, Entry, Event, NAMESPACE};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::seen::Seen;
use crate::shown;

const REPEAT_FAILURES: u64 = 4;
const FIX_LOOP_FAILURES: u64 = 10;
const UNREADABLE_LINES: u64 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum Kind {
    RepeatFailure,
    FixLoop,
    LogIncomplete,
}

/// All text in a flag is safe to print.
#[derive(Debug, Serialize)]
#[non_exhaustive]
pub struct Flag {
    pub flag: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trajectory: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    /// `event_id` is what the log says, neither cut nor escaped.
    #[cfg(unix)]
    #[serde(skip)]
    pub(crate) whole_event_id: bool,
    pub count: u64,
    /// Why a log is incomplete, in our own words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[derive(Debug)]
#[non_exhaustive]
pub struct Summary {
    pub actions: u64,
    pub failed: u64,
    pub unknown: u64,
    pub gaps: u64,
}

/// What is held of an action until its outcome is known.
#[derive(Default)]
struct Act {
    /// Of the shell command and its noted size.
    command_key: Option<u64>,
    /// Of the trajectory, arguments and noted sizes of any other action.
    arguments_key: Option<u64>,
    /// Of the whole name; `name` is cut.
    name_key: Option<u64>,
    changes_files: bool,
    detached: bool,
    task: Option<u64>,
    name: Option<String>,
    command: Option<String>,
}

#[derive(Default)]
struct Failures {
    since_change: u64,
    since_success: u64,
    changes: u64,
}

struct At<'a> {
    trajectory: Option<&'a str>,
    event_id: Option<&'a str>,
}

/// The rules for one run. They use no clock, disk or network.
#[derive(Default)]
pub struct Rules {
    hasher: RandomState,
    failures: Seen<Failures>,
    open: Seen<Act>,
    done: Seen<()>,
    /// The action that started each background task, and its id.
    tasks: Seen<(Option<u64>, Act)>,
    run: Option<String>,
    flags: Vec<Flag>,
    raised: Vec<Kind>,
    changes: u64,
    actions: u64,
    succeeded: u64,
    failed: u64,
    unreadable: u64,
    reported_unreadable: u64,
    cut: u64,
    too_long: u64,
    too_deep: u64,
    forgotten: u64,
}

impl Rules {
    pub fn new() -> Self {
        Self::default()
    }

    /// Gives the flags that this entry raises. Each comes once for a run.
    pub fn take(&mut self, entry: &Entry) -> Vec<Flag> {
        let nowhere = At {
            trajectory: None,
            event_id: None,
        };
        match entry {
            Entry::Unreadable { .. } => {
                self.unreadable += 1;
                self.unreadable_lines(self.unreadable, &nowhere);
            }
            Entry::TooLong { .. } => {
                self.too_long += 1;
                self.incomplete("long-line", self.too_long, &nowhere);
            }
            Entry::TooDeep { .. } => {
                self.too_deep += 1;
                self.incomplete("deep", self.too_deep, &nowhere);
            }
            Entry::Event {
                trajectory_id,
                event,
            } => self.event(trajectory_id.as_deref(), event),
        }
        std::mem::take(&mut self.flags)
    }

    pub fn summary(&self) -> Summary {
        Summary {
            actions: self.actions,
            failed: self.failed,
            unknown: self.actions.saturating_sub(self.succeeded + self.failed),
            gaps: self
                .unreadable
                .max(self.reported_unreadable)
                .saturating_add(self.cut)
                .saturating_add(self.too_long + self.too_deep + self.forgotten),
        }
    }

    fn event(&mut self, trajectory: Option<&str>, event: &Event) {
        let at = At {
            trajectory,
            event_id: event.event_id.as_deref(),
        };
        let patch = event.trajectory.as_ref();
        let ours = patch.and_then(|patch| patch.extensions.get(NAMESPACE));
        if self.run.is_none() {
            let id = ours.and_then(|ours| ours.get("run_id")?.as_str());
            self.run = id.or(trajectory).map(shown);
        }
        let count = |key| ours.and_then(|ours| ours.get(key)?.as_u64()).unwrap_or(0);
        self.cut = self.cut.max(count("cut"));
        if self.cut > 0 {
            self.incomplete("cut", self.cut, &at);
        }
        self.reported_unreadable = self.reported_unreadable.max(count("unreadable"));
        self.unreadable_lines(self.reported_unreadable, &at);
        if patch.is_some_and(|patch| patch.status.as_deref() == Some("lost")) {
            self.incomplete("lost", 1, &at);
        }
        let in_step = event.step.iter().flat_map(|step| &step.actions);
        for action in event.action.iter().chain(in_step) {
            self.action(action, &at);
        }
    }

    fn action(&mut self, action: &Action, at: &At) {
        let id = action.action_id.as_deref();
        let id = id.map(|id| self.hasher.hash_one((at.trajectory, id)));
        if id.is_some_and(|id| self.done.get(id).is_some()) {
            return;
        }
        let task = action.task_id.as_deref();
        let task = task.map(|task| self.hasher.hash_one(task));
        let detached = action.task_detached == Some(true);
        let success = success(action);

        if let (false, Some(task), Some(success)) = (detached, task, success)
            && let Some((start, _)) = self.tasks.get(task)
            && (start.is_none() || *start != id)
            && let Some((_, start)) = self.tasks.remove(task)
        {
            // A call that only reported the end is not an action of its own.
            if id.and_then(|id| self.open.remove(id)).is_some() {
                self.actions = self.actions.saturating_sub(1);
            }
            self.close(id);
            self.settle(start, success, at);
            return;
        }

        let mut act = match id.and_then(|id| self.open.remove(id)) {
            Some(act) => act,
            None => {
                self.actions += 1;
                Act::default()
            }
        };
        self.describe(&mut act, action, at.trajectory);
        act.task = act.task.or(task);
        act.detached |= detached;
        match (success, act.task) {
            (Some(false), _) => self.settle(act, false, at),
            (Some(true), _) if !act.detached => self.settle(act, true, at),
            // A background start stays unknown until its task ends.
            (_, Some(task)) if act.detached => {
                if self.tasks.insert(task, (id, act)) {
                    self.forgot(at);
                }
            }
            _ => {
                if let Some(id) = id
                    && self.open.insert(id, act)
                {
                    self.forgot(at);
                }
                return;
            }
        }
        self.close(id);
    }

    fn close(&mut self, id: Option<u64>) {
        if let Some(id) = id {
            self.done.insert(id, ());
        }
    }

    fn describe(&self, act: &mut Act, action: &Action, trajectory: Option<&str>) {
        let parts = parts(action.canonical.as_ref());
        act.changes_files |= parts.iter().any(|part| {
            part.file_write.is_some() || part.file_move.is_some() || part.file_delete.is_some()
        });
        if let (None, Some(name)) = (act.name_key, &action.name) {
            act.name_key = Some(self.hasher.hash_one(name));
            act.name = Some(shown(name));
        }
        let shell = action.canonical.as_ref();
        let command = shell.and_then(|all| all.shell_command.as_ref()?.command.as_deref());
        let sizes: Vec<(&String, &Value)> = action
            .modified_fields
            .iter()
            .filter(|(field, _)| field.starts_with("arguments"))
            .collect();
        if let Some(command) = command {
            // Only the size of the command: that of its description may vary.
            let size = action.modified_fields.get("arguments.command");
            let size = size.map(Value::to_string);
            // A result may repeat the command without its size.
            if act.command_key.is_none() || size.is_some() {
                act.command_key = Some(self.hasher.hash_one((trajectory, command, size)));
                act.command = Some(shown(command));
            }
        } else if act.arguments_key.is_none() {
            let arguments = action.arguments.as_ref().filter(|all| !all.is_empty());
            if arguments.is_some() || !sizes.is_empty() {
                let arguments = arguments.and_then(|all| serde_json::to_string(all).ok());
                let sizes = serde_json::to_string(&sizes).unwrap_or_default();
                act.arguments_key = Some(self.hasher.hash_one((trajectory, arguments, sizes)));
            }
        }
    }

    /// What makes two actions the same; `None` if it is never compared.
    fn key(&self, act: &Act) -> Option<u64> {
        let other = || {
            let arguments = act.arguments_key?;
            Some(self.hasher.hash_one((1, arguments, act.name_key)))
        };
        let command = act.command_key.map(|key| self.hasher.hash_one((0, key)));
        command.or_else(other)
    }

    fn settle(&mut self, act: Act, success: bool, at: &At) {
        let key = self.key(&act);
        if success {
            self.succeeded += 1;
            self.changes += u64::from(act.changes_files);
            if let Some(key) = key {
                self.failures.remove(key);
            }
            return;
        }
        self.failed += 1;
        let Some(key) = key else { return };
        let mut failures = self.failures.remove(key).unwrap_or_default();
        if failures.changes != self.changes {
            failures.since_change = 0;
            failures.changes = self.changes;
        }
        failures.since_change += 1;
        failures.since_success += 1;
        for (flag, count, limit) in [
            (Kind::RepeatFailure, failures.since_change, REPEAT_FAILURES),
            (Kind::FixLoop, failures.since_success, FIX_LOOP_FAILURES),
        ] {
            if count >= limit {
                let mut flag = self.flag(flag, count, at);
                flag.name.clone_from(&act.name);
                flag.command.clone_from(&act.command);
                self.raise(flag);
            }
        }
        if self.failures.insert(key, failures) {
            self.forgot(at);
        }
    }

    fn flag(&self, flag: Kind, count: u64, at: &At) -> Flag {
        let event_id = at.event_id.map(shown);
        Flag {
            #[cfg(unix)]
            whole_event_id: event_id.as_deref() == at.event_id,
            flag,
            run: self.run.clone(),
            trajectory: at.trajectory.map(shown),
            event_id,
            count,
            why: None,
            name: None,
            command: None,
        }
    }

    fn incomplete(&mut self, why: &'static str, count: u64, at: &At) {
        let mut flag = self.flag(Kind::LogIncomplete, count, at);
        flag.why = Some(why);
        self.raise(flag);
    }

    fn raise(&mut self, flag: Flag) {
        if !self.raised.contains(&flag.flag) {
            self.raised.push(flag.flag);
            self.flags.push(flag);
        }
    }

    fn unreadable_lines(&mut self, count: u64, at: &At) {
        if count >= UNREADABLE_LINES {
            self.incomplete("unreadable", count, at);
        }
    }

    fn forgot(&mut self, at: &At) {
        self.forgotten += 1;
        self.incomplete("limit", self.forgotten, at);
    }
}

/// The action's canonical form and those inside it.
fn parts(canonical: Option<&Canonical>) -> Vec<&Canonical> {
    let mut all: Vec<&Canonical> = canonical.into_iter().collect();
    let mut next = 0;
    while let Some(&part) = all.get(next) {
        all.extend(part.multi.iter().flat_map(|multi| &multi.actions));
        next += 1;
    }
    all
}

/// `None` if the record does not say how the action ended.
fn success(action: &Action) -> Option<bool> {
    let codes: Vec<i64> = parts(action.canonical.as_ref())
        .iter()
        .filter_map(|part| part.shell_command.as_ref()?.exit_code)
        .collect();
    if action.errored == Some(true) || action.error.is_some() || codes.iter().any(|&code| code != 0)
    {
        Some(false)
    } else {
        (action.errored == Some(false) || !codes.is_empty()).then_some(true)
    }
}
