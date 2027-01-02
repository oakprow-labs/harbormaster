//! What a person can ask and tell the waker of this machine.
//!
//! A waker that runs has the lock of its state. [`status`] and [`dry_run`] only read, so
//! they work beside it. The others need the lock, and [`end_here`] ends the waker for it.

use std::collections::BTreeSet;
use std::error::Error;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use harbormaster_client::Task;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout};

use crate::agent::{self, Files, Left, OldRun};
use crate::board::{Failure, Reader};
use crate::config::Config;
use crate::rules::{Cause, Held, Start, decide_on, is_switch_on};
use crate::shown;
use crate::state::State;
use crate::state_file::{self, StateError, StateFile};
use crate::waker::{now, reason, refuse_streams};

/// How long a waker has to end its runs and itself.
const WAKER_ENDS: Duration = Duration::from_secs(60);

/// How long one run has to be over, after it was ended by force.
const RUN_ENDS: Duration = Duration::from_secs(20);

pub type Answer = Result<(), Box<dyn Error>>;

/// Says how things are: the switch, this machine's waker, the runs, the limits and what is
/// held back.
pub async fn status(
    server: SocketAddr,
    config: &Config,
    folder: &Path,
    mut say: impl FnMut(&str),
) -> Answer {
    let path = folder.join("state");
    let state = state_file::read(&path)?;
    let look = look(server, config, &state).await;
    say(&format!(
        "the switch on the board: {}",
        match &look {
            Ok(look) => switch_text(look.switch.as_ref()),
            Err(e) => format!("not known: {e}"),
        }
    ));
    let waker = match state_file::waker_id(&path) {
        Some(id) if agent::is_waker(id).await => Some(id),
        _ => None,
    };
    match waker {
        Some(id) => say(&format!("a waker runs with this folder: process {id}")),
        None if state_file::was_used(&path) => say("no waker runs with this folder"),
        None => say("no waker has run with this folder yet"),
    }
    if state.stopped() {
        say("stopped by the switch, until a person starts it here");
    }

    let now = now();
    say(&format!(
        "all sessions: {} of {} runs in the last hour",
        state.starts_in_hour(now),
        config.runs_per_hour
    ));
    for session in &config.sessions {
        let past = state.sessions.get(&session.name).cloned();
        let (past, limits) = (past.unwrap_or_default(), &session.limits);
        say(&format!(
            "{}: {} of {} runs in the last hour, {} of {} for pings about no task, {} of {} \
             failures in a row",
            session.name,
            past.starts_in_hour(now),
            limits.runs_per_hour,
            past.taskless_ping_starts_in_hour(now),
            limits.taskless_ping_runs_per_hour,
            past.failures,
            limits.failures
        ));
    }
    for (name, started, group) in state.runs() {
        let run = run_text(started, group, waker.is_some()).await;
        say(&format!("{name}: {run}"));
    }
    let look = look?;
    // Its own line says that already.
    let held = look.held.iter().filter(|held| held.cause != Cause::Stopped);
    for line in held {
        say(&line.to_string());
    }
    Ok(())
}

async fn run_text(started: i64, group: Option<u32>, has_waker: bool) -> String {
    match group {
        None => "a run was about to begin".into(),
        Some(group) if !agent::may_exist(group).await => {
            "its run is over; the waker notes that when it runs".into()
        }
        Some(group) if agent::is_led_since(group, started).await => {
            format!("runs, as process group {group}")
        }
        // The clock may have been set since, so this can be a healthy run.
        Some(group) if has_waker => format!(
            "process group {group} is in use, by its run or by another program; the log of the \
             waker says so if it does not know that group"
        ),
        Some(group) => format!(
            "held back: process group {group} is in use, by what is left of the last run or by \
             another program; end it, or end the waker and use `forget-run`"
        ),
    }
}

fn switch_text(task: Option<&Task>) -> String {
    match task {
        None => "off, as there is none".into(),
        Some(_) if is_switch_on(task) => "on".into(),
        Some(task) => format!("off, its task is {}", shown(&task.state)),
    }
}

/// Says whom the next look at the board would start. Nobody is started, and nothing is
/// written, here or on the board.
pub async fn dry_run(
    server: SocketAddr,
    config: &Config,
    folder: &Path,
    mut say: impl FnMut(&str),
) -> Answer {
    refuse_streams(config, folder)?;
    let state = state_file::read(&folder.join("state"))?;
    let look = look(server, config, &state).await?;
    for start in &look.starts {
        let name = &start.session;
        say(&format!("{name}: would be started for {}", reason(start)));
    }
    for held in &look.held {
        say(&held.to_string());
    }
    if look.starts.is_empty() {
        say("nobody would be started");
    }
    Ok(())
}

struct Look {
    switch: Option<Task>,
    starts: Vec<Start>,
    held: BTreeSet<Held>,
}

/// One look at the board, with all that would come of it.
async fn look(server: SocketAddr, config: &Config, state: &State) -> Result<Look, Failure> {
    let mut reader = Reader::new(server);
    let mut connection = reader.connect().await?;
    let switch = connection.switch().await?;
    let (mut board, pings) = reader.board(&mut connection, config, state).await?;
    board.switch_on = is_switch_on(switch.as_ref());
    let first = decide_on(config, state, &board, &pings, now());
    let (mut held, mut starts) = (first.held, Vec::new());
    let (mut state, mut next) = (first.state, first.start);
    while let Some(start) = next {
        starts.push(start);
        let decision = decide_on(config, &state, &board, &pings, now());
        // The others are held back only by the starts that did not happen.
        held.extend(decision.held.into_iter().filter(|h| h.session.is_none()));
        (state, next) = (decision.state, decision.start);
    }
    Ok(Look {
        switch,
        starts,
        held,
    })
}

/// Lets this machine's waker start agents again after it saw the switch off. It does not
/// turn the switch on, which would be for all machines.
pub async fn start(server: SocketAddr, folder: &Path) -> Answer {
    let file = open(folder)?;
    let mut state = file.load()?;
    let switch = Reader::new(server).connect().await?.switch().await?;
    if !is_switch_on(switch.as_ref()) {
        let switch = switch_text(switch.as_ref());
        return Err(format!(
            "the switch on the board is {switch}; `switch-on` turns it on for all machines"
        )
        .into());
    }
    state.resume();
    Ok(file.save(&state)?)
}

/// Forgets the failures of `session`, for a person who has seen to their cause.
pub fn reset(folder: &Path, session: &str) -> Answer {
    let file = open(folder)?;
    let mut state = file.load()?;
    if !state.sessions.contains_key(session) {
        return Err(format!("the state has no session {}", shown(session)).into());
    }
    state.forget_failures(session);
    Ok(file.save(&state)?)
}

/// Takes the last run of `session` as over, for a person who has seen that its process group
/// is another program now. A run that surely goes on is not forgotten.
pub async fn forget_run(folder: &Path, session: &str) -> Answer {
    let file = open(folder)?;
    let mut state = file.load()?;
    let run = state.runs().into_iter().find(|(name, ..)| name == session);
    let Some((_, started, group)) = run else {
        return Err(format!("no run of {} is noted as going on", shown(session)).into());
    };
    let run = OldRun::find(Files::new(folder, session), group, started).await;
    match run.left {
        Left::Nothing | Left::Unsure(_) => {}
        Left::Group(group) => {
            return Err(
                format!("the run goes on in process group {group}; `stop --now` ends it").into(),
            );
        }
        Left::NoGroup => {
            return Err("something of the run goes on, and has to be ended by hand".into());
        }
    }
    state.run_cut_off(session);
    Ok(file.save(&state)?)
}

/// Ends this machine's waker and the process groups of all runs, also of those that an
/// earlier waker left behind. A program that left its group is not seen. No waker with this
/// folder starts anybody until a person starts it again.
pub async fn end_here(folder: &Path, mut say: impl FnMut(&str)) -> Answer {
    let path = folder.join("state");
    let until = Instant::now() + WAKER_ENDS;
    let mut asked = None;
    let file = loop {
        match open(folder) {
            Ok(opened) => break opened,
            Err(e) if !matches!(e.downcast_ref(), Some(StateError::InUse)) => return Err(e),
            Err(_) if Instant::now() > until => {
                return Err(
                    "the waker here did not end, or another one took its place; stop the \
                     service that starts it, or end it by hand, then try again: the stop is not \
                     noted here yet"
                        .into(),
                );
            }
            Err(_) => {}
        }
        // A service manager may have started another one.
        let id = state_file::waker_id(&path).filter(|id| asked != Some(*id));
        if let Some(id) = id
            && agent::ask_waker_to_end(id).await
        {
            say(&format!("the waker, process {id}, was asked to end"));
            asked = Some(id);
        }
        sleep(Duration::from_millis(100)).await;
    };

    let mut state = file.load()?;
    state.stop();
    // If this fails, the runs are to end all the same.
    let mut written = file.save(&state);
    let mut runs = JoinSet::new();
    let mut left_over = false;
    for (name, started, group) in state.runs() {
        let run = OldRun::find(Files::new(folder, &name), group, started).await;
        match run.left {
            Left::Nothing => state.run_cut_off(&name),
            Left::Group(_) => {
                let cut = watch::Sender::new(true).subscribe();
                runs.spawn(async move {
                    let over = timeout(RUN_ENDS, run.finish(Duration::ZERO, cut)).await;
                    (name, over.is_ok())
                });
            }
            Left::Unsure(group) => {
                left_over = true;
                say(&format!(
                    "{name}: process group {group} may be what is left of its run or another \
                     program, so it was not ended"
                ));
            }
            Left::NoGroup => {
                left_over = true;
                say(&format!("{name}: its run has to be ended by hand"));
            }
        }
    }
    while let Some(ended) = runs.join_next().await {
        let (name, over) = ended?;
        if over {
            say(&format!("{name}: its run was ended"));
            state.run_cut_off(&name);
        } else {
            left_over = true;
            say(&format!("{name}: its run is still not over"));
        }
    }
    if written.is_ok() {
        written = file.save(&state);
    }
    written?;
    if left_over {
        return Err("not every run here is surely over".into());
    }
    Ok(())
}

/// The state in `folder`, for this process alone. A folder in which no waker has run is a
/// mistake.
fn open(folder: &Path) -> Result<StateFile, Box<dyn Error>> {
    let path = folder.join("state");
    if !state_file::was_used(&path) {
        return Err(format!("no waker has run with the folder {folder:?}").into());
    }
    Ok(StateFile::open(&path)?)
}
