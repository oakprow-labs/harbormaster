//! Configs and boards for the tests.

use std::collections::BTreeMap;

use harbormaster_client::{Note, Task};
use harbormaster_waker::config::Config;
use harbormaster_waker::ping;
use harbormaster_waker::rules::{Board, Cause, Decision, Held, Start, decide, tasks_to_count};
use harbormaster_waker::state::State;

pub const PROGRAM: &str = if cfg!(windows) {
    r"C:\bin\agent.exe"
} else {
    "/bin/agent"
};

/// A config with these sessions, each a name and further lines.
pub fn config(general: &str, sessions: &[(&str, &str)]) -> Config {
    let mut text = format!("{general}\n");
    for (name, lines) in sessions {
        text.push_str(&format!("[{name}]\nprogram = {PROGRAM}\n{lines}\n"));
    }
    Config::parse(&text).unwrap()
}

pub fn alice() -> Config {
    config("", &[("pc/alice", "")])
}

/// A note that is on `task`, if that is not empty, and arrived at `at`.
pub fn note(id: &str, author: &str, task: &str, at: i64, body: &str) -> Note {
    let mut note = Note::new(id, 0, author, "handoff", body);
    note.task = (!task.is_empty()).then(|| task.to_owned());
    note.received_at = Some(at);
    note
}

pub fn task(id: &str, assignee: Option<&str>, version: i64) -> Task {
    serde_json::from_value(serde_json::json!({
        "id": id, "title": "T", "state": "open", "version": version, "assignee": assignee,
    }))
    .unwrap()
}

/// A board that waking is allowed on.
#[derive(Clone, Default)]
pub struct Seen {
    pub tasks: Vec<Task>,
    pub notes: Vec<Note>,
}

impl Seen {
    /// The board as the polling loop gives it: with the count of each task that is asked for.
    pub fn board(&self, config: &Config, state: &State) -> Board {
        let count = |task: String| {
            let notes: Vec<Note> = self
                .notes
                .iter()
                .filter(|note| note.task.as_ref() == Some(&task))
                .cloned()
                .collect();
            (task, ping::count(&notes))
        };
        let pings_on_task: BTreeMap<_, _> = tasks_to_count(config, state, &self.notes)
            .into_iter()
            .map(count)
            .collect();
        Board {
            switch_on: true,
            open_tasks: self.tasks.clone(),
            notes: self.notes.clone(),
            pings_on_task,
            claimed_tasks: Vec::new(),
            server_time: None,
        }
    }
}

/// A waker that has looked at an empty board once, so every ping is a new one.
pub struct Waker {
    pub config: Config,
    pub state: State,
}

impl Waker {
    pub fn new(config: Config) -> Self {
        let mut waker = Self {
            config,
            state: State::default(),
        };
        assert_eq!(waker.look(&Seen::default(), 0), None);
        waker
    }

    pub fn decide(&self, seen: &Seen, now: i64) -> Decision {
        let board = seen.board(&self.config, &self.state);
        decide(&self.config, &self.state, &board, now)
    }

    /// Decides and keeps the new state.
    pub fn look(&mut self, seen: &Seen, now: i64) -> Option<Start> {
        let decision = self.decide(seen, now);
        self.state = decision.state;
        decision.start
    }

    /// Looks, and ends the run at once if there is one.
    pub fn runs(&mut self, seen: &Seen, now: i64) -> bool {
        let start = self.look(seen, now);
        if let Some(start) = &start {
            self.state.run_ended(&start.session, true, now);
        }
        start.is_some()
    }

    pub fn causes(&self, seen: &Seen, now: i64) -> Vec<Cause> {
        let held = self.decide(seen, now).held;
        held.into_iter().map(|Held { cause, .. }| cause).collect()
    }
}
