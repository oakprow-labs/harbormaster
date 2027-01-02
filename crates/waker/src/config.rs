//! The config file: which sessions may be started, how, and how often.
//!
//! ```text
//! runs-per-hour = 20
//!
//! [pc/alice]
//! program = /usr/local/bin/agent
//! arg = --once
//! arg = Look at your tasks and pings on the board.
//! dir = /home/alice/work
//! ```
//!
//! An `arg` line is one argument, spaces included: no shell ever reads it. A line that
//! starts with `#` is a comment.
//!
//! `stream = claude` in a session's part keeps what its agent prints, in the folder that
//! `streams` at the top names.

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::shown;

/// The most that `runs-per-hour` of a session can be.
pub const MAX_RUNS_PER_HOUR: u32 = 100;

/// A whole config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The least time between two looks at the board.
    pub poll: Duration,
    /// How many runs all sessions together may have in any 60 minutes.
    pub runs_per_hour: u32,
    /// Where the streams of the sessions that have one are kept.
    pub streams: Option<PathBuf>,
    /// In the order of the file; at least one.
    pub sessions: Vec<Session>,
}

/// A session that may be started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// `machine/name`.
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub dir: Option<PathBuf>,
    /// Whether a task for the bare machine starts this session.
    pub machine_tasks: bool,
    /// What its agent prints, if that is to be kept.
    pub stream: Option<Stream>,
    pub limits: Limits,
}

impl Session {
    /// The part of the name before the `/`.
    pub fn machine(&self) -> &str {
        self.name.split('/').next().unwrap_or_default()
    }
}

/// The kind of what an agent prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Stream {
    /// The line by line JSON of Claude Code.
    Claude,
}

/// The limits of one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Runs in any 60 minutes.
    pub runs_per_hour: u32,
    /// Runs in any 60 minutes that a ping about no task had a part in.
    pub taskless_ping_runs_per_hour: u32,
    /// How many pings a task may have, by anybody and for anybody, before a further one
    /// starts nobody.
    pub pings_per_task: u32,
    /// How often one open task starts the session while its version stays the same.
    pub starts_per_task: u32,
    /// After this many failures in a row the session is left alone.
    pub failures: u32,
    /// How long a run may take.
    pub run_time: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            runs_per_hour: 6,
            taskless_ping_runs_per_hour: 2,
            pings_per_task: 10,
            starts_per_task: 3,
            failures: 5,
            run_time: Duration::from_secs(60 * 60),
        }
    }
}

/// What is wrong with a config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    /// Counted from 1.
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    /// Reads the text of a config file. Anything it does not know is an error.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let mut general = Keys::default();
        let mut sessions: Vec<(usize, String, Keys)> = Vec::new();
        for (index, whole) in text.lines().enumerate() {
            let line = index + 1;
            let fail = |message: String| Err(ConfigError { line, message });
            let content = whole.trim();
            if content.is_empty() || content.starts_with('#') {
                continue;
            }
            if content.contains(char::is_control) {
                return fail("has a control character".into());
            }
            if let Some(name) = content.strip_prefix('[') {
                let Some(name) = name.strip_suffix(']') else {
                    return fail("a session is written [machine/name]".into());
                };
                if !is_session_name(name) {
                    return fail(format!("{} is not a name like pc/alice", quoted(name)));
                }
                if sessions.iter().any(|(_, other, _)| other == name) {
                    return fail(format!("{} is listed twice", quoted(name)));
                }
                sessions.push((line, name.to_owned(), Keys::default()));
                continue;
            }
            let Some((key, value)) = content.split_once('=') else {
                return fail("is not `key = value`".into());
            };
            let (key, value) = (key.trim(), value.trim());
            if value.is_empty() {
                return fail(format!("{} has no value", quoted(key)));
            }
            let keys = match sessions.last_mut() {
                Some((_, _, keys)) => keys,
                None => &mut general,
            };
            if key != "arg" && keys.0.iter().any(|(_, other, _)| other == key) {
                return fail(format!("{} is given twice", quoted(key)));
            }
            keys.0.push((line, key.to_owned(), value.to_owned()));
        }

        let poll = general.number("poll-seconds", 2..=3600)?.unwrap_or(10);
        let runs_per_hour = general.number("runs-per-hour", 0..=1000)?.unwrap_or(20);
        let streams = general.path("streams")?;
        general.nothing_left()?;
        let mut listed = Vec::new();
        for (line, name, keys) in sessions {
            let session = session(line, name, keys)?;
            if session.stream.is_some() && streams.is_none() {
                let name = quoted(&session.name);
                let message = format!("{name} has `stream`, which needs `streams` at the top");
                return Err(ConfigError { line, message });
            }
            if session.machine_tasks
                && listed
                    .iter()
                    .any(|s: &Session| s.machine_tasks && s.machine() == session.machine())
            {
                let message = "another session has `machine-tasks = yes` for this machine".into();
                return Err(ConfigError { line, message });
            }
            listed.push(session);
        }
        if listed.is_empty() {
            return Err(ConfigError {
                line: text.lines().count().max(1),
                message: "the file ends and lists no session".into(),
            });
        }
        Ok(Self {
            poll: Duration::from_secs(poll.into()),
            runs_per_hour,
            streams,
            sessions: listed,
        })
    }
}

fn session(line: usize, name: String, mut keys: Keys) -> Result<Session, ConfigError> {
    let Some(program) = keys.path("program")? else {
        let message = format!("{} has no `program`", quoted(&name));
        return Err(ConfigError { line, message });
    };
    let dir = keys.path("dir")?;
    let mut args = Vec::new();
    while let Some((_, arg)) = keys.take("arg") {
        args.push(arg);
    }
    let machine_tasks = match keys.take("machine-tasks") {
        None => false,
        Some((line, value)) => match value.as_str() {
            "yes" => true,
            "no" => false,
            _ => {
                let message = "`machine-tasks` is yes or no".into();
                return Err(ConfigError { line, message });
            }
        },
    };
    let stream = match keys.take("stream") {
        None => None,
        Some((_, value)) if value == "claude" => Some(Stream::Claude),
        Some((line, _)) => {
            let message = "`stream` is claude".into();
            return Err(ConfigError { line, message });
        }
    };
    let usual = Limits::default();
    let limits = Limits {
        runs_per_hour: keys
            .number("runs-per-hour", 0..=MAX_RUNS_PER_HOUR)?
            .unwrap_or(usual.runs_per_hour),
        taskless_ping_runs_per_hour: keys
            .number("taskless-ping-runs-per-hour", 0..=MAX_RUNS_PER_HOUR)?
            .unwrap_or(usual.taskless_ping_runs_per_hour),
        pings_per_task: keys
            .number("pings-per-task", 0..=1000)?
            .unwrap_or(usual.pings_per_task),
        starts_per_task: keys
            .number("starts-per-task", 1..=100)?
            .unwrap_or(usual.starts_per_task),
        failures: keys.number("failures", 1..=100)?.unwrap_or(usual.failures),
        run_time: keys
            .number("run-minutes", 1..=24 * 60)?
            .map_or(usual.run_time, |m| Duration::from_secs(u64::from(m) * 60)),
    };
    keys.nothing_left()?;
    Ok(Session {
        name,
        program,
        args,
        dir,
        machine_tasks,
        stream,
        limits,
    })
}

/// `text` as [`shown`] gives it, unless it may be a database URL or a part of one.
fn quoted(text: &str) -> String {
    if text.contains([':', '@', '?', '=']) || text.contains("%40") {
        "a text that is not shown, as it may hold a password".into()
    } else {
        shown(text)
    }
}

/// Letters, digits and marks of ASCII only, as other text can look the same and differ.
/// `:` and `,` end the name in a ping, so a name cannot have them.
fn is_session_name(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_graphic() && !matches!(c, ':' | ',' | '/');
    let part = |part: &str| !part.is_empty() && part.chars().all(allowed);
    name.len() <= 200
        && name
            .split_once('/')
            .is_some_and(|(machine, session)| part(machine) && part(session))
}

/// The keys of one part of the file that nobody has asked for yet: line, key, value.
#[derive(Default)]
struct Keys(Vec<(usize, String, String)>);

impl Keys {
    fn take(&mut self, key: &str) -> Option<(usize, String)> {
        let at = self.0.iter().position(|(_, other, _)| other == key)?;
        let (line, _, value) = self.0.remove(at);
        Some((line, value))
    }

    fn number(
        &mut self,
        key: &str,
        range: RangeInclusive<u32>,
    ) -> Result<Option<u32>, ConfigError> {
        let Some((line, value)) = self.take(key) else {
            return Ok(None);
        };
        match value.parse() {
            Ok(number) if range.contains(&number) => Ok(Some(number)),
            _ => Err(ConfigError {
                line,
                message: format!(
                    "`{key}` is a whole number from {} to {}",
                    range.start(),
                    range.end()
                ),
            }),
        }
    }

    /// A whole path, so that neither `PATH` nor the folder the waker runs in decides what
    /// is started.
    fn path(&mut self, key: &str) -> Result<Option<PathBuf>, ConfigError> {
        let Some((line, value)) = self.take(key) else {
            return Ok(None);
        };
        if Path::new(&value).is_absolute() {
            return Ok(Some(value.into()));
        }
        let message = format!("`{key}` is a whole path, not {}", quoted(&value));
        Err(ConfigError { line, message })
    }

    fn nothing_left(&self) -> Result<(), ConfigError> {
        match self.0.first() {
            None => Ok(()),
            Some((line, key, _)) => Err(ConfigError {
                line: *line,
                message: format!("{} is not a key that is known here", quoted(key)),
            }),
        }
    }
}
