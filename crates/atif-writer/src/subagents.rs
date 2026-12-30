//! What is remembered of the subagents of a run and of the calls and
//! background tasks of all its agents. Every memory has a limit.

use std::collections::{HashMap, VecDeque};

use harbormaster_atif::Outcome;

/// The most entries of one memory of calls or tasks.
const MAX_REMEMBERED: usize = 1000;
const MAX_SUBAGENTS: usize = 256;

/// A map that forgets the entry that was put longest ago.
pub(crate) struct Bounded<T> {
    entries: HashMap<String, T>,
    by_age: VecDeque<String>,
}

impl<T> Default for Bounded<T> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            by_age: VecDeque::new(),
        }
    }
}

impl<T> Bounded<T> {
    pub fn put(&mut self, key: String, value: T) {
        if self.entries.insert(key.clone(), value).is_some() {
            self.by_age.retain(|kept| *kept != key);
        }
        self.by_age.push_back(key);
        while self.by_age.len() > MAX_REMEMBERED {
            if let Some(oldest) = self.by_age.pop_front() {
                self.entries.remove(&oldest);
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<&T> {
        self.entries.get(key)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut T> {
        self.entries.get_mut(key)
    }

    pub fn take(&mut self, key: &str) -> Option<T> {
        let value = self.entries.remove(key)?;
        self.by_age.retain(|kept| kept != key);
        Some(value)
    }
}

struct Subagent {
    /// Its `agent_id`, or else the call that started it.
    id: String,
    /// The call it works for now.
    call: Option<String>,
    ended: bool,
}

/// The subagents seen so far, in the order they appeared.
#[derive(Default)]
pub(crate) struct Subagents(Vec<Subagent>);

impl Subagents {
    /// Takes note of a line of this subagent, and says whether it is its
    /// first one. `None` if there are too many to take in another.
    pub fn line(&mut self, id: &str, call: Option<&str>) -> Option<bool> {
        if let Some(known) = self.0.iter_mut().find(|known| known.id == id) {
            // Another call resumes it.
            if call.is_some() && known.call.as_deref() != call {
                known.call = call.map(str::to_owned);
                known.ended = false;
            }
            return Some(false);
        }
        if self.0.len() == MAX_SUBAGENTS {
            return None;
        }
        self.0.push(Subagent {
            id: id.to_owned(),
            call: call.map(str::to_owned),
            ended: false,
        });
        Some(true)
    }

    /// The result of a call ends those that still work for it.
    pub fn end_of_call(&mut self, call: &str) -> Vec<String> {
        self.end(|known| !known.ended && known.call.as_deref() == Some(call))
    }

    /// The end of a background task ends the subagent of that id, also over an
    /// earlier end, and those that still work for the call of the task.
    pub fn end_of_task(&mut self, task: &str, call: Option<&str>) -> Vec<String> {
        self.end(|known| {
            known.id == task || (!known.ended && call.is_some() && known.call.as_deref() == call)
        })
    }

    /// Those that have not ended.
    pub fn open(&mut self) -> Vec<String> {
        self.end(|known| !known.ended)
    }

    fn end(&mut self, which: impl Fn(&Subagent) -> bool) -> Vec<String> {
        let mut ids = Vec::new();
        for known in self.0.iter_mut().filter(|known| which(known)) {
            known.ended = true;
            ids.push(known.id.clone());
        }
        ids
    }
}

/// The status of a trajectory that ended this way.
pub(crate) fn status(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Completed => "completed",
        Outcome::Failed => "failed",
        Outcome::Cancelled => "cancelled",
        Outcome::Lost => "lost",
    }
}
