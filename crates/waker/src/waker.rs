//! The loop: look at the board, decide, write the state, start.

use std::collections::BTreeSet;
use std::env;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use harbormaster_atif::{About, End as RunEnd, Outcome};
use tokio::sync::watch;
use tokio::task::{JoinError, JoinSet};
use tokio::time::{Instant, sleep_until, timeout};

use crate::agent::{self, Files, Finished, How, Left, OldRun, Run};
use crate::board::{Failure, Reader};
use crate::config::{Config, Limits, Session, Stream};
use crate::pace::next_look;
use crate::rules::{Held, Start, after_first_looks, decide_on};
use crate::run::{End, RunError};
use crate::shown;
use crate::state::State;
use crate::state_file::{StateError, StateFile};
use crate::streams::{self, RunStream};

/// How long the runs have to end when the waker ends. One that is not over then stays in the
/// state as running.
const LAST_WAIT: Duration = Duration::from_secs(20);

/// The wait if the one that is wanted is more than the clock can tell.
const LONGEST_REST: Duration = Duration::from_secs(24 * 60 * 60);

/// The most lines about sessions that are held back after one decision.
const MOST_LINES: usize = 20;

/// What came of a run that was watched.
struct Watched {
    session: String,
    how: How,
    /// Why its stream is not whole, if a write of it failed.
    not_whole: Option<String>,
    /// The folder of its stream, if it may have one, and what to write there.
    end: Option<(PathBuf, RunEnd)>,
}

struct Waker<'a, S> {
    config: &'a Config,
    folder: PathBuf,
    file: StateFile,
    /// What is on disk.
    state: State,
    reader: Reader,
    /// Each ends when its run is over.
    runs: JoinSet<Watched>,
    cut: watch::Sender<bool>,
    /// What the last decision held back.
    held: BTreeSet<Held>,
    say: S,
}

pub(crate) async fn run<S: FnMut(&str)>(
    server: SocketAddr,
    config: &Config,
    folder: &Path,
    say: S,
    quit: impl Future<Output = ()>,
) -> Result<End, RunError> {
    refuse_streams(config, folder)?;
    let file = StateFile::open(&folder.join("state"))?;
    file.sign().map_err(StateError::Io)?;
    let state = file.load()?;
    if !agent::can_end_groups().await {
        return Err(RunError::NoGroups);
    }
    let mut waker = Waker {
        config,
        folder: folder.to_owned(),
        file,
        state,
        reader: Reader::new(server),
        runs: JoinSet::new(),
        cut: watch::Sender::new(false),
        held: BTreeSet::new(),
        say,
    };
    waker.watch_old_runs().await;
    let end = tokio::select! {
        biased;
        () = quit => Ok(End::Quit),
        worked = waker.work() => worked.map(|()| End::Switch),
    };
    // Nobody would watch the runs that are left, also after an error.
    let cut_off = waker.cut_off().await;
    let end = end?;
    cut_off?;
    Ok(end)
}

/// An error if the streams could fill the disk that the state is on, in its own folder.
pub(crate) fn refuse_streams(config: &Config, folder: &Path) -> Result<(), RunError> {
    match &config.streams {
        Some(streams) if streams::is_within(streams, folder) => {
            Err(RunError::Streams(streams.clone()))
        }
        _ => Ok(()),
    }
}

impl<S: FnMut(&str)> Waker<'_, S> {
    /// Returns when the switch is off and all runs are over.
    async fn work(&mut self) -> Result<(), StateError> {
        let mut failures = 0;
        let mut last = Failure::new();
        while !self.state.stopped() {
            let began = Instant::now();
            match self.look().await? {
                Ok(()) if failures > 0 => {
                    self.say("reads the board again");
                    failures = 0;
                    last.clear();
                }
                Ok(()) => {}
                Err(failure) => {
                    failures += 1;
                    if failure != last {
                        self.say(&format!("cannot read the board: {failure}"));
                        last = failure;
                    }
                }
            }
            let wait = next_look(self.config.poll, began.elapsed(), failures);
            if !self.state.stopped() {
                self.rest(wait).await?;
            }
        }
        self.say("stopped by the switch: nobody is started here until a person starts it again");
        self.drain().await
    }

    /// One look at the board, and the starts that come of it. The inner error is one of the
    /// server and worth another try.
    async fn look(&mut self) -> Result<Result<(), Failure>, StateError> {
        while let Some(over) = self.runs.try_join_next() {
            self.over(over)?;
        }
        let mut connection = match self.reader.connect().await {
            Ok(connection) => connection,
            Err(failure) => return Ok(Err(failure)),
        };
        match connection.is_switch_on().await {
            Ok(true) => {}
            Ok(false) => return self.stop().map(Ok),
            Err(failure) => return Ok(Err(failure)),
        }
        let board = self
            .reader
            .board(&mut connection, self.config, &self.state)
            .await;
        let (board, pings) = match board {
            Ok(looked) => looked,
            Err(failure) => return Ok(Err(failure)),
        };
        // Kept before any start: a look that ends early must not be a first look again.
        self.keep(after_first_looks(self.config, &self.state, &pings))?;
        loop {
            let decision = decide_on(self.config, &self.state, &board, &pings, now());
            self.report(decision.held);
            let Some(start) = decision.start else {
                return self.keep(decision.state).map(Ok);
            };
            match connection.is_switch_on().await {
                Ok(true) => {}
                Ok(false) => return self.stop().map(Ok),
                Err(failure) => return Ok(Err(failure)),
            }
            if let Some(task) = &start.task {
                match connection.is_as_seen(task, &board).await {
                    Ok(true) => {}
                    // The next look shows what became of it.
                    Ok(false) => return Ok(Ok(())),
                    Err(failure) => return Ok(Err(failure)),
                }
            }
            self.keep(decision.state)?;
            self.start(&start)?;
        }
    }

    fn stop(&mut self) -> Result<(), StateError> {
        let mut state = self.state.clone();
        state.stop();
        self.keep(state)
    }

    /// Writes the state if it is not what is on disk already.
    fn keep(&mut self, state: State) -> Result<(), StateError> {
        if state != self.state {
            self.file.save(&state)?;
            self.state = state;
        }
        Ok(())
    }

    /// Starts what the state on disk already says is started.
    fn start(&mut self, start: &Start) -> Result<(), StateError> {
        let name = &start.session;
        let Some(session) = self.config.sessions.iter().find(|s| s.name == *name) else {
            return Ok(());
        };
        let files = Files::new(&self.folder, name);
        let stream = self.stream(session, start);
        let folder = stream.as_ref().map(|stream| stream.folder.clone());
        let prepared = match stream {
            Some(stream) => Run::prepare_streamed(session, start, files, stream),
            None => Run::prepare(session, start, files),
        };
        let waiting = match prepared {
            Ok(waiting) => waiting,
            Err(e) => {
                if let Some(folder) = folder {
                    streams::remove(&folder);
                }
                return self.over(Ok(Watched {
                    session: name.clone(),
                    how: How::Failed(format!("could not start: {e}")),
                    not_whole: None,
                    end: None,
                }));
            }
        };
        let mut state = self.state.clone();
        state.run_in_group(name, waiting.group());
        // If this fails, the program never begins.
        self.keep(state)?;
        let run = waiting.go();
        self.say(&format!("{name}: started for {}", reason(start)));
        let (name, limit, cut) = (name.clone(), session.limits.run_time, self.cut.subscribe());
        self.runs.spawn(async move {
            let Finished {
                how,
                not_whole,
                cut,
            } = run.finish(limit, cut).await;
            let end = folder.map(|folder| {
                let outcome = match how {
                    How::Well => Outcome::Completed,
                    How::Failed(_) => Outcome::Failed,
                    How::CutOff => Outcome::Cancelled,
                };
                (folder, RunEnd { outcome, cut })
            });
            Watched {
                session: name,
                how,
                not_whole,
                end,
            }
        });
        Ok(())
    }

    /// The folder for the stream of the run that the state says is started, if the session
    /// keeps one. A run goes on without it after any error.
    fn stream(&mut self, session: &Session, start: &Start) -> Option<RunStream> {
        let kind = match session.stream? {
            Stream::Claude => "claude",
        };
        let streams = self.config.streams.as_deref()?;
        let mut going = BTreeSet::new();
        let mut started = 0;
        for (name, at, _) in self.state.runs() {
            going.insert(streams::run_id(&name, at));
            if name == start.session {
                started = at;
            }
        }
        let seconds = u64::try_from(started).unwrap_or_default();
        let longest = session.limits.run_time.saturating_add(agent::GRACE);
        // Without a `dir` the agent starts where the waker is.
        let work_folder = session.dir.clone().or_else(|| env::current_dir().ok());
        let about = About {
            run_id: streams::run_id(&start.session, started),
            session: start.session.clone(),
            stream: kind.to_owned(),
            work_folder: work_folder.unwrap_or_default(),
            started: seconds,
            latest_end: seconds.saturating_add(longest.as_secs()),
            task: start.task.clone(),
            note: start.note.clone(),
        };
        let opened = streams::open(streams, &self.folder, &about, &going);
        opened
            .map_err(|e| {
                let name = &start.session;
                self.say(&format!("{name}: runs without a stream: {streams:?}: {e}"));
            })
            .ok()
    }

    /// Watches the runs that the state says are going on, which an earlier waker started.
    async fn watch_old_runs(&mut self) {
        for (name, started, group) in self.state.runs() {
            let files = Files::new(&self.folder, &name);
            let run = OldRun::find(files, group, started).await;
            let goes_on = match run.left {
                Left::Nothing => None,
                Left::Group(_) => Some("a run from before is not over".to_owned()),
                Left::NoGroup => {
                    Some("a run from before is not over, and has to be ended by hand".to_owned())
                }
                Left::Unsure(group) => Some(format!(
                    "process group {group} may be a run from before; it has to end, or be ended \
                     by hand or let go of with `forget-run`, before the next start"
                )),
            };
            if let Some(goes_on) = goes_on {
                self.say(&format!("{name}: {goes_on}"));
            }
            let session = self.config.sessions.iter().find(|s| s.name == name);
            let limits = session.map_or_else(Limits::default, |session| session.limits);
            // By a clock that was set back it could have longer than a new run.
            let had = now().saturating_sub(started).max(0);
            let left = limits
                .run_time
                .saturating_sub(Duration::from_secs(had.unsigned_abs()));
            let cut = self.cut.subscribe();
            let streams = self.config.streams.as_ref();
            // Also for a session that no longer keeps a stream: the folder shows whether this
            // run did.
            let folder = streams.map(|streams| streams.join(streams::run_id(&name, started)));
            self.runs.spawn(async move {
                let how = run.finish(left, cut).await;
                // Its output went to the waker that is gone.
                let lost = RunEnd {
                    outcome: Outcome::Lost,
                    cut: true,
                };
                Watched {
                    session: name,
                    how,
                    not_whole: None,
                    end: folder.map(|folder| (folder, lost)),
                }
            });
        }
    }

    /// Waits until the next look, and notes the runs that end meanwhile.
    async fn rest(&mut self, wait: Duration) -> Result<(), StateError> {
        let now = Instant::now();
        let until = now.checked_add(wait).unwrap_or(now + LONGEST_REST);
        loop {
            tokio::select! {
                () = sleep_until(until) => return Ok(()),
                Some(over) = self.runs.join_next() => self.over(over)?,
            }
        }
    }

    async fn drain(&mut self) -> Result<(), StateError> {
        while let Some(over) = self.runs.join_next().await {
            self.over(over)?;
        }
        Ok(())
    }

    /// Ends all runs. An end that cannot be written is an error, but only after the others
    /// have been ended too.
    async fn cut_off(&mut self) -> Result<(), StateError> {
        self.cut.send_replace(true);
        let mut written = Ok(());
        let all = async {
            while let Some(over) = self.runs.join_next().await {
                let kept = self.over(over);
                if written.is_ok() {
                    written = kept;
                }
            }
        };
        if timeout(LAST_WAIT, all).await.is_err() {
            self.say("a run is still not over; the next start waits for it");
        }
        written
    }

    fn over(&mut self, over: Result<Watched, JoinError>) -> Result<(), StateError> {
        let Ok(Watched {
            session: name,
            how,
            not_whole,
            end,
        }) = over
        else {
            // Its session stays marked as running, so it is not started again.
            self.say("a run is not watched any more");
            return Ok(());
        };
        if let Some(why) = not_whole {
            self.say(&format!("{name}: the stream is not whole: {why}"));
        }
        // Before the state: a waker that dies in between finds the end there.
        if let Some((folder, end)) = end
            && let Err(e) = streams::write_end(&folder, &end)
        {
            self.say(&format!(
                "{name}: the end of the run is not written: {folder:?}: {e}"
            ));
        }
        let mut state = self.state.clone();
        match &how {
            How::CutOff => state.run_cut_off(&name),
            _ => state.run_ended(&name, matches!(how, How::Well), now()),
        }
        self.say(&match how {
            How::Well => format!("{name}: the run is over"),
            How::Failed(why) => format!("{name}: the run failed: {why}"),
            How::CutOff => format!("{name}: the run was ended, as this program ends"),
        });
        self.keep(state)
    }

    /// Says what is held back, but not again what the last decision held back already.
    fn report(&mut self, held: BTreeSet<Held>) {
        let new: Vec<_> = held.difference(&self.held).map(Held::to_string).collect();
        for line in new.iter().take(MOST_LINES) {
            self.say(line);
        }
        if let Some(more @ 1..) = new.len().checked_sub(MOST_LINES) {
            self.say(&format!("{more} more are held back"));
        }
        self.held = held;
    }

    fn say(&mut self, line: &str) {
        (self.say)(line);
    }
}

pub(crate) fn reason(start: &Start) -> String {
    let mut reasons = Vec::new();
    if let Some(task) = &start.task {
        reasons.push(format!("task {} (of {})", shown(task), start.tasks));
    }
    if let Some(note) = &start.note {
        reasons.push(format!("note {} (of {})", shown(note), start.pings));
    }
    reasons.join(" and ")
}

/// Unix seconds. A clock from before 1970 gives 0, so that all earlier runs still count.
pub(crate) fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| {
        i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
    })
}
