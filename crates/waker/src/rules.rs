//! Who is started next, and why somebody is not.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use harbormaster_client::{Note, Task};

use crate::config::{Config, Session};
use crate::ping::pinged;
use crate::shown;
use crate::state::{SessionState, State, ping_key};

/// The id of the task that is the switch: agents are started only while it is open.
pub const SWITCH_TASK: &str = "harbormaster-waker-switch";

/// The longest id that is given to a program, in bytes: the longest that a server takes.
const MAX_ID_BYTES: usize = 1024;

/// How long after the end of a claim, by the server's clock, its task counts again, in
/// seconds. A renewal that the server took in time and has not written yet, and a small
/// correction of the server's clock, fit in it.
const ENDED_CLAIM_MARGIN: i64 = 60;

/// Reads the board's answer to a question for [`SWITCH_TASK`]. No such task is off, and so
/// is every state but `open`.
pub fn is_switch_on(task: Option<&Task>) -> bool {
    task.is_some_and(|task| task.id == SWITCH_TASK && task.state == "open")
}

/// One whole look at the board. If any part of it could not be read there is no `Board`, so
/// nothing is decided and nobody is started.
#[derive(Debug, Clone)]
pub struct Board {
    /// What [`is_switch_on`] said.
    pub switch_on: bool,
    pub open_tasks: Vec<Task>,
    /// Notes that may be pings, old ones too.
    pub notes: Vec<Note>,
    /// How many pings each task has, for the tasks that [`tasks_to_count`] gave.
    pub pings_on_task: BTreeMap<String, usize>,
    /// The claimed tasks, with claims that are live and claims that have ended.
    pub claimed_tasks: Vec<Task>,
    /// The server's clock when it was asked for `claimed_tasks`. `None` from a server
    /// that does not say, and then no claim counts as ended.
    pub server_time: Option<i64>,
}

/// A session to start, and what for. The ids are safe to hand to a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub session: String,
    /// An open task for the session, or one whose claim by the session has ended: the one
    /// that was the reason for the fewest starts.
    pub task: Option<String>,
    /// How many such tasks there are for it.
    pub tasks: usize,
    /// The ping that arrived first.
    pub note: Option<String>,
    /// The task that this ping is about.
    pub note_task: Option<String>,
    /// How many different pings this start answers.
    pub pings: usize,
}

/// Something that starts nobody for now. It reads the same as long as the cause does, so it
/// can be reported once.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Held {
    /// `None` if it holds for every session.
    pub session: Option<String>,
    pub cause: Cause,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cause {
    /// The switch is off, or was off and nobody has started this waker again.
    Stopped,
    /// All sessions together had as many runs in an hour as they may.
    AllRuns,
    /// The session's run is not over.
    Running,
    /// Too many failures in a row.
    Failures,
    /// The last run failed not long ago.
    Waits,
    /// The session had as many runs in an hour as it may.
    Runs,
    /// The same, for runs because of pings about no task.
    TasklessPingRuns,
    /// The task has too many pings.
    PingsOnTask { task: String },
    /// Nobody counted the pings on the task.
    PingsNotCounted { task: String },
    /// The task was the reason for as many starts as it may be.
    TaskStarts { task: String, version: i64 },
    /// The server did not say when the note arrived.
    NoArrival { note: String },
    /// An id that is not handed to a program.
    OddId { id: String },
}

impl fmt::Display for Held {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(session) = &self.session {
            write!(f, "{session}: ")?;
        }
        match &self.cause {
            Cause::Stopped => write!(f, "stopped by the switch, until a person starts it here"),
            Cause::AllRuns => write!(f, "all sessions together had their runs for this hour"),
            Cause::Running => write!(f, "a run is not over; the rest waits for one more"),
            Cause::Failures => write!(f, "failed too often in a row, until a person resets it"),
            Cause::Waits => write!(f, "waits after a run that failed"),
            Cause::Runs => write!(f, "had its runs for this hour"),
            Cause::TasklessPingRuns => {
                write!(f, "had its runs for pings about no task for this hour")
            }
            Cause::PingsOnTask { task } => write!(f, "too many pings on task {}", shown(task)),
            Cause::PingsNotCounted { task } => {
                write!(f, "the pings on task {} are not counted", shown(task))
            }
            Cause::TaskStarts { task, version } => write!(
                f,
                "task {} at version {version} had all its starts",
                shown(task)
            ),
            Cause::NoArrival { note } => {
                write!(f, "note {} has no time of arrival", shown(note))
            }
            Cause::OddId { id } => write!(f, "the id {} is not handed on", shown(id)),
        }
    }
}

/// What to do after a look at the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// What to remember from now on, with the start already in it. If it differs from what
    /// is on disk, write it first. Start nobody if that fails.
    pub state: State,
    /// At most one. For the next, read the switch again and decide again with `state`.
    pub start: Option<Start>,
    pub held: BTreeSet<Held>,
}

/// A ping for a listed session by somebody else, without its text: all that a look has to
/// keep of one, however long the note is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Heard {
    session: String,
    key: String,
    note: String,
    task: Option<String>,
    received_at: Option<i64>,
}

impl Heard {
    pub(crate) fn of(config: &Config, note: &Note) -> Option<Self> {
        let name = pinged(&note.body).filter(|name| *name != note.author)?;
        config
            .sessions
            .iter()
            .find(|session| session.name == name)?;
        Some(Self {
            session: name.to_owned(),
            key: ping_key(note),
            note: note.id.clone(),
            task: note.task.clone(),
            received_at: note.received_at,
        })
    }

    /// The memory that keeping it takes.
    #[cfg(unix)]
    pub(crate) fn bytes(&self) -> usize {
        let task = self.task.as_ref().map_or(0, String::len);
        size_of::<Self>() + self.session.len() + self.key.len() + self.note.len() + task
    }
}

pub(crate) fn heard(config: &Config, notes: &[Note]) -> Vec<Heard> {
    let pings = notes.iter().filter_map(|note| Heard::of(config, note));
    pings.collect()
}

/// The tasks whose pings have to be counted before [`decide`]: those that a new ping for a
/// listed session is about.
pub fn tasks_to_count(config: &Config, state: &State, notes: &[Note]) -> BTreeSet<String> {
    tasks_with_new_pings(config, state, &heard(config, notes))
}

pub(crate) fn tasks_with_new_pings(
    config: &Config,
    state: &State,
    pings: &[Heard],
) -> BTreeSet<String> {
    let mut state = state.clone();
    let mut found = BTreeSet::new();
    for session in &config.sessions {
        if let Some(past) = state.sessions.get_mut(&session.name) {
            let new = new_pings(past, session, pings);
            found.extend(new.into_iter().filter_map(|ping| ping.heard.task.clone()));
        }
    }
    found
}

/// `state`, with the pings that are there at the first look for a session taken as handled.
pub(crate) fn after_first_looks(config: &Config, state: &State, pings: &[Heard]) -> State {
    let mut state = state.clone();
    for session in &config.sessions {
        if !state.sessions.contains_key(&session.name) {
            let past = state.sessions.entry(session.name.clone()).or_default();
            let pings = new_pings(past, session, pings);
            past.remember(pings.into_iter().map(Ping::handled));
        }
    }
    state
}

/// Decides whom to start, if anybody. `now` is in Unix seconds, by this machine's clock.
///
/// Once a run has ended, take a new look at the board first: an old one may still show the
/// task that the run has done.
pub fn decide(config: &Config, state: &State, board: &Board, now: i64) -> Decision {
    let pings = heard(config, &board.notes);
    decide_on(config, state, board, &pings, now)
}

/// [`decide`], with the pings already taken from the notes: `board.notes` is not read.
pub(crate) fn decide_on(
    config: &Config,
    state: &State,
    board: &Board,
    heard: &[Heard],
    now: i64,
) -> Decision {
    let mut state = after_first_looks(config, state, heard);
    let mut held = BTreeSet::new();
    let mut hold = |session: Option<&Session>, cause| {
        let session = session.map(|session| session.name.clone());
        held.insert(Held { session, cause });
    };

    state.stopped |= !board.switch_on;
    let mut may_start = !state.stopped;
    if state.stopped {
        hold(None, Cause::Stopped);
    }

    // A claim raises the version of its task. That is no change that earns new starts, or an
    // agent that claims and dies each time would be started without end.
    for task in &board.claimed_tasks {
        if config.sessions.iter().any(|session| holds(session, task)) {
            state.follow_claim(&task.id, task.version);
        }
    }

    // The two lists are read one after the other, so a task can be in both. The higher
    // version is the later one, and at the same version the claim holds.
    let claimed_at = versions(&board.claimed_tasks, "claimed");
    let open_at = versions(&board.open_tasks, "open");

    let mut ready = Vec::new();
    for session in &config.sessions {
        let past = state.sessions.entry(session.name.clone()).or_default();
        let mut pings = new_pings(past, session, heard);
        let past = past.clone();
        let mut hold = |cause| hold(Some(session), cause);

        let limits = &session.limits;
        let taskless_left =
            past.taskless_ping_starts_in_hour(now) < limits.taskless_ping_runs_per_hour as usize;
        pings.retain(|ping| {
            let taskless = ping.heard.task.is_none();
            let cause = ping_cause(ping.heard, board, limits.pings_per_task)
                .or((taskless && !taskless_left).then_some(Cause::TasklessPingRuns));
            cause.map(&mut hold).is_none()
        });
        let mut tasks: Vec<&Task> = Vec::new();
        let open = board
            .open_tasks
            .iter()
            .filter(|task| is_open(task, session))
            .filter(|task| {
                let claim = claimed_at.get(task.id.as_str());
                claim.is_none_or(|claim| *claim < task.version)
            });
        let left = board
            .claimed_tasks
            .iter()
            .filter(|task| holds(session, task) && has_ended(task.lease_until, board.server_time))
            .filter(|task| {
                let open = open_at.get(task.id.as_str());
                open.is_none_or(|open| *open <= task.version)
            });
        for task in open.chain(left) {
            if !is_plain_id(&task.id) {
                hold(Cause::OddId {
                    id: task.id.clone(),
                });
            } else if state.task_starts(&task.id, task.version) >= limits.starts_per_task {
                let (task, version) = (task.id.clone(), task.version);
                hold(Cause::TaskStarts { task, version });
            } else {
                tasks.push(task);
            }
        }
        if pings.is_empty() && tasks.is_empty() {
            continue;
        }

        let cause = if past.running {
            Some(Cause::Running)
        } else if past.failures >= limits.failures {
            Some(Cause::Failures)
        } else if past.waits(now) {
            Some(Cause::Waits)
        } else if past.starts_in_hour(now) >= limits.runs_per_hour as usize {
            Some(Cause::Runs)
        } else {
            None
        };
        match cause {
            Some(cause) => hold(cause),
            None => ready.push((
                past.starts.last().map(|start| start.at),
                session,
                tasks,
                pings,
            )),
        }
    }

    if !ready.is_empty() && state.starts_in_hour(now) >= config.runs_per_hour as usize {
        hold(None, Cause::AllRuns);
        may_start = false;
    }
    // Whoever has waited longest goes first, so that the limit for all is shared.
    let next = ready
        .into_iter()
        .filter(|_| may_start)
        .min_by_key(|(last_start, ..)| *last_start);
    let start = next.map(|(_, session, tasks, pings)| {
        let listed = || board.open_tasks.iter().chain(&board.claimed_tasks);
        state.forget_tasks(|id| listed().any(|task| task.id == id));
        record(&mut state, session, &tasks, pings, now)
    });
    Decision { state, start, held }
}

fn record(
    state: &mut State,
    session: &Session,
    tasks: &[&Task],
    pings: Vec<Ping<'_>>,
    now: i64,
) -> Start {
    let task = tasks
        .iter()
        .min_by_key(|task| (state.task_starts(&task.id, task.version), &task.id));
    let first = pings.first().map(|ping| ping.heard);
    let start = Start {
        session: session.name.clone(),
        task: task.map(|task| task.id.clone()),
        tasks: tasks.len(),
        note: first.map(|ping| ping.note.clone()),
        note_task: first.and_then(|ping| ping.task.clone()),
        pings: pings.len(),
    };
    if let Some(task) = task {
        state.count_task_start(&task.id, task.version);
    }
    let taskless_ping = pings.iter().any(|ping| ping.heard.task.is_none());
    let past = state.sessions.entry(session.name.clone()).or_default();
    past.remember(pings.into_iter().map(Ping::handled));
    past.started(now, taskless_ping);
    start
}

struct Ping<'a> {
    /// The first one with its key.
    heard: &'a Heard,
    /// When the last one arrived.
    last_arrival: i64,
}

impl Ping<'_> {
    fn handled(self) -> (String, i64) {
        (self.heard.key.clone(), self.last_arrival)
    }
}

/// The pings for `session` that were not handled, one for each key, in the order they
/// arrived.
fn new_pings<'a>(past: &mut SessionState, session: &Session, pings: &'a [Heard]) -> Vec<Ping<'a>> {
    let mut pings: Vec<&Heard> = pings
        .iter()
        .filter(|ping| ping.session == session.name)
        .collect();
    // A note without a time goes last, so that it does not stand for a copy that has one.
    pings.sort_by_key(|ping| (ping.received_at.is_none(), ping.received_at, &ping.note));
    let mut places = BTreeMap::new();
    let mut new: Vec<Ping<'a>> = Vec::new();
    for heard in pings {
        if past.seen(&heard.key, heard.received_at) {
            continue;
        }
        let last_arrival = heard.received_at.unwrap_or(0);
        let place = *places.entry(heard.key.as_str()).or_insert(new.len());
        match new.get_mut(place) {
            Some(ping) => ping.last_arrival = ping.last_arrival.max(last_arrival),
            None => new.push(Ping {
                heard,
                last_arrival,
            }),
        }
    }
    new
}

/// Why a ping starts nobody, whatever the session has done so far.
fn ping_cause(ping: &Heard, board: &Board, pings_per_task: u32) -> Option<Cause> {
    if ping.received_at.is_none() {
        let note = ping.note.clone();
        return Some(Cause::NoArrival { note });
    }
    let ids = std::iter::once(&ping.note).chain(&ping.task);
    if let Some(id) = ids.into_iter().find(|id| !is_plain_id(id)) {
        return Some(Cause::OddId { id: id.clone() });
    }
    let task = ping.task.clone()?;
    match board.pings_on_task.get(&task) {
        // The ping itself is on the task.
        None | Some(0) => Some(Cause::PingsNotCounted { task }),
        Some(count) if *count > pings_per_task as usize => Some(Cause::PingsOnTask { task }),
        Some(_) => None,
    }
}

/// The version of each task of a list that is in this state.
fn versions<'a>(tasks: &'a [Task], state: &str) -> BTreeMap<&'a str, i64> {
    let tasks = tasks.iter().filter(|task| task.state == state);
    tasks.map(|task| (task.id.as_str(), task.version)).collect()
}

fn is_open(task: &Task, session: &Session) -> bool {
    task.state == "open" && is_for(task, session)
}

/// Whether the task is for the session and claimed by it, whether or not the claim is live.
fn holds(session: &Session, task: &Task) -> bool {
    task.state == "claimed" && task.owner.as_deref() == Some(&session.name) && is_for(task, session)
}

/// Whether a claim ended long enough ago. Only the server's clock says so: the one of this
/// machine may be wrong by any amount.
fn has_ended(lease_until: Option<i64>, server_time: Option<i64>) -> bool {
    match (lease_until, server_time) {
        (Some(until), Some(now)) => now.saturating_sub(until) >= ENDED_CLAIM_MARGIN,
        _ => false,
    }
}

fn is_for(task: &Task, session: &Session) -> bool {
    task.id != SWITCH_TASK
        && task.assignee.as_deref().is_some_and(|assignee| {
            assignee == session.name || (session.machine_tasks && assignee == session.machine())
        })
}

fn is_plain_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID_BYTES && !id.contains(char::is_control)
}
