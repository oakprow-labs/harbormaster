//! What the waker has to remember, also after a restart.

use std::collections::BTreeMap;

use harbormaster_client::Note;
use serde::{Deserialize, Serialize};

use crate::config::MAX_RUNS_PER_HOUR;
use crate::fnv;

/// How many different pings are remembered for each session. When there are more, the ones
/// that arrived first are forgotten, and from then on no ping that arrived at that time or
/// before starts the session. The same text in a later note counts as new again.
pub const REMEMBERED_PINGS: usize = 5000;

/// From this many tasks on, the ones that are no longer open or claimed are forgotten.
const REMEMBERED_TASKS: usize = 5000;

/// More than this many starts of one session cannot matter to its hourly limit. They are
/// not dropped by their age: a clock that is set forward and back would drop them early.
const REMEMBERED_STARTS: usize = MAX_RUNS_PER_HOUR as usize;

/// The window of the hourly limits, in seconds.
const HOUR: i64 = 60 * 60;

/// What happened so far. Times are Unix seconds. A new one has seen nothing: the first
/// decision for a session takes all pings that are there as handled.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    /// The switch was seen off, and no person has started this waker again since.
    pub(crate) stopped: bool,
    pub(crate) tasks: BTreeMap<String, TaskStarts>,
    pub(crate) sessions: BTreeMap<String, SessionState>,
}

/// How often a task was the reason for a start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TaskStarts {
    version: i64,
    starts: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SessionState {
    /// In the order they happened.
    pub(crate) starts: Vec<StartedAt>,
    /// Set together with the start and cleared when the run is over.
    pub(crate) running: bool,
    /// The process group of the run, for a waker that did not start it itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) group: Option<u32>,
    /// In a row.
    pub(crate) failures: u32,
    pub(crate) failed_at: i64,
    /// For each ping that was handled, the last arrival of a note with its key.
    pub(crate) pings: BTreeMap<String, i64>,
    /// Pings that arrived up to this moment are too old to start the session.
    pub(crate) forgotten_until: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StartedAt {
    pub(crate) at: i64,
    /// A ping about no task had a part in it.
    pub(crate) taskless_ping: bool,
}

/// Whether `now` is at most `seconds` after `at`. Times are whole seconds, so the last one
/// still counts, and so does an `at` that is later than `now`: the clock was set back.
pub(crate) fn within(at: i64, seconds: i64, now: i64) -> bool {
    now <= at.saturating_add(seconds)
}

impl State {
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// Notes that the switch was seen off. Only [`State::resume`] undoes it.
    pub fn stop(&mut self) {
        self.stopped = true;
    }

    /// For a person who starts this waker again after the switch was off.
    pub fn resume(&mut self) {
        self.stopped = false;
    }

    /// For a person who has looked into why a session failed.
    pub fn forget_failures(&mut self, session: &str) {
        if let Some(session) = self.sessions.get_mut(session) {
            session.failures = 0;
        }
    }

    /// Notes that the run of `session` is over. A program that could not be started, one that
    /// ended with an error and one that ran too long did not go `well`.
    pub fn run_ended(&mut self, session: &str, well: bool, now: i64) {
        let Some(session) = self.sessions.get_mut(session) else {
            return;
        };
        session.over();
        if well {
            session.failures = 0;
        } else {
            session.failures = session.failures.saturating_add(1);
            session.failed_at = now;
        }
    }

    /// Notes the process group of the run of `session`, once it has one.
    pub fn run_in_group(&mut self, session: &str, group: u32) {
        if let Some(session) = self.sessions.get_mut(session) {
            session.group = session.running.then_some(group);
        }
    }

    /// Notes that the waker ended the run of `session` because it ends itself. That says
    /// nothing about how the run went.
    pub fn run_cut_off(&mut self, session: &str) {
        if let Some(session) = self.sessions.get_mut(session) {
            session.over();
        }
    }

    /// The runs that are not noted as over: the session, when it was started, and its process
    /// group if that is known.
    #[cfg(unix)]
    pub(crate) fn runs(&self) -> Vec<(String, i64, Option<u32>)> {
        let running = self.sessions.iter().filter(|(_, past)| past.running);
        running
            .map(|(name, past)| {
                let started = past.starts.last().map_or(0, |start| start.at);
                (name.clone(), started, past.group)
            })
            .collect()
    }

    /// The starts of all sessions in the last hour, also of those no longer listed.
    pub(crate) fn starts_in_hour(&self, now: i64) -> usize {
        self.sessions
            .values()
            .map(|session| session.starts_in_hour(now))
            .sum()
    }

    /// How often this task was the reason for a start at this version.
    pub(crate) fn task_starts(&self, id: &str, version: i64) -> u32 {
        self.tasks
            .get(id)
            .filter(|task| task.version == version)
            .map_or(0, |task| task.starts)
    }

    pub(crate) fn count_task_start(&mut self, id: &str, version: i64) {
        let starts = self.task_starts(id, version).saturating_add(1);
        let task = TaskStarts { version, starts };
        self.tasks.insert(id.to_owned(), task);
    }

    /// Takes the starts of a task along to the version that a claim gave it, never back: the
    /// claim may be older than what was seen of the task.
    pub(crate) fn follow_claim(&mut self, id: &str, version: i64) {
        if let Some(task) = self.tasks.get_mut(id) {
            task.version = task.version.max(version);
        }
    }

    /// A task that is neither open nor claimed now has a higher version once it is open
    /// again.
    pub(crate) fn forget_tasks(&mut self, is_open: impl Fn(&str) -> bool) {
        if self.tasks.len() > REMEMBERED_TASKS {
            self.tasks.retain(|id, _| is_open(id));
        }
    }
}

impl SessionState {
    fn over(&mut self) {
        self.running = false;
        self.group = None;
    }

    /// Whether the ping was handled or is too old. If it was handled, this arrival is kept,
    /// so that the text is remembered for as long as notes with it are new.
    pub(crate) fn seen(&mut self, key: &str, arrived: Option<i64>) -> bool {
        if let Some(last) = self.pings.get_mut(key) {
            *last = arrived.unwrap_or(0).max(*last);
            return true;
        }
        arrived.is_some_and(|arrived| arrived <= self.forgotten_until)
    }

    pub(crate) fn remember(&mut self, pings: impl IntoIterator<Item = (String, i64)>) {
        self.pings.extend(pings);
        let Some(over) = self.pings.len().checked_sub(REMEMBERED_PINGS + 1) else {
            return;
        };
        let mut arrivals: Vec<i64> = self.pings.values().copied().collect();
        arrivals.sort_unstable();
        self.forgotten_until = self.forgotten_until.max(arrivals[over]);
        let until = self.forgotten_until;
        self.pings.retain(|_, arrived| *arrived > until);
    }

    pub(crate) fn starts_in_hour(&self, now: i64) -> usize {
        self.count_starts(now, |_| true)
    }

    pub(crate) fn taskless_ping_starts_in_hour(&self, now: i64) -> usize {
        self.count_starts(now, |start| start.taskless_ping)
    }

    fn count_starts(&self, now: i64, which: impl Fn(&StartedAt) -> bool) -> usize {
        self.starts
            .iter()
            .filter(|start| within(start.at, HOUR, now) && which(start))
            .count()
    }

    pub(crate) fn started(&mut self, at: i64, taskless_ping: bool) {
        self.running = true;
        self.group = None;
        self.starts.push(StartedAt { at, taskless_ping });
        let extra = self.starts.len().saturating_sub(REMEMBERED_STARTS);
        self.starts.drain(..extra);
    }

    /// Whether the session has to wait after its last failure: a minute, then twice as long
    /// after each further one, up to an hour.
    pub(crate) fn waits(&self, now: i64) -> bool {
        const FIRST: i64 = 60;
        let Some(doublings) = self.failures.checked_sub(1) else {
            return false;
        };
        let wait = (FIRST << doublings.min(6)).min(HOUR);
        within(self.failed_at, wait, now)
    }
}

/// Two pings by the same author, about the same task and with the same text have the same
/// key. The text names the session.
pub(crate) fn ping_key(note: &Note) -> String {
    let mut bytes = Vec::new();
    let task = note.task.as_deref();
    for part in [Some(note.author.as_str()), task, Some(note.body.trim())] {
        // The length keeps the parts apart; no task and an empty id differ.
        let length = part.map_or(u64::MAX, |part| part.len() as u64);
        bytes.extend(length.to_le_bytes());
        bytes.extend(part.unwrap_or_default().as_bytes());
    }
    fnv::hash(&bytes)
}
