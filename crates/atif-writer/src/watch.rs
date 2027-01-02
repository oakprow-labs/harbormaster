//! Follows every run in `STREAMS` into `LOGS`. Once an hour it removes old
//! logs, but none of a run that it still follows, and the raw files of ended
//! runs whose log is old or gone. It also finishes a removal of raw files that
//! stopped half way. The caller calls [`Watch::look`] about once a second.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use harbormaster_atif::{create_file, open_plain};

use crate::clean::{MAX_LOG_AGE, MAX_LOG_BYTES, clean_but};
use crate::follow::{ABOUT, Disk, Follower, Look, remove_run};
use crate::log_folder::{LOG, check_folder};

/// The file in `LOGS` that the one writer holds locked.
const LOCK: &str = "follow.lock";
/// How long after an error a run is tried again.
const RETRY: Duration = Duration::from_secs(10);
const CLEAN_EVERY: Duration = Duration::from_secs(60 * 60);
/// The most different messages that are remembered, and so said, for one run
/// or for the folders.
const MAX_SAID: usize = 8;

/// The one writer of a `LOGS` folder.
pub struct Watch {
    streams: PathBuf,
    logs: PathBuf,
    /// Locked for as long as this lives.
    _lock: File,
    runs: BTreeMap<OsString, Watched>,
    cleaned: Option<SystemTime>,
    said: Said,
}

struct Watched {
    follower: Follower,
    failed: Option<SystemTime>,
    /// Its log is ended, and it is not looked at again.
    ended: bool,
    left_alone: bool,
    said: Said,
}

#[derive(Default)]
struct Said(Vec<String>);

impl Said {
    /// Adds the message to `out` if it has not been there before.
    fn once(&mut self, message: String, out: &mut Vec<String>) {
        if self.0.len() < MAX_SAID && !self.0.contains(&message) {
            self.0.push(message.clone());
            out.push(message);
        }
    }
}

impl Watch {
    /// Takes the lock of `logs`. Both folders have to be there, be real folders
    /// that only their owner may write to, and lie apart.
    pub fn open(streams: &Path, logs: &Path) -> io::Result<Self> {
        check_folder(streams)?;
        check_folder(logs)?;
        let (from, to) = (fs::canonicalize(streams)?, fs::canonicalize(logs)?);
        if from.starts_with(&to) || to.starts_with(&from) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "STREAMS and LOGS may not be the same folder or lie in one another",
            ));
        }
        Ok(Self {
            streams: streams.to_owned(),
            logs: logs.to_owned(),
            _lock: lock(&logs.join(LOCK))?,
            runs: BTreeMap::new(),
            cleaned: None,
            said: Said::default(),
        })
    }

    /// Looks once at every run, and gives what is to be said about it. No
    /// error stops the other runs, and each is given once.
    pub fn look(&mut self, disk: &mut impl Disk, now: SystemTime) -> Vec<String> {
        let mut out = Vec::new();
        for (folder, what) in [(&self.streams, "STREAMS"), (&self.logs, "LOGS")] {
            if let Err(error) = check_folder(folder) {
                self.said
                    .once(format!("cannot use {what}: {error}"), &mut out);
                return out;
            }
        }
        let listed = self.find();
        if let Err(error) = &listed {
            self.said
                .once(format!("cannot list the runs: {error}"), &mut out);
        }
        let listed = listed.is_ok();
        self.runs
            .retain(|name, run| run.look(name, &self.streams, listed, disk, now, &mut out));
        // After the runs: what has just ended is counted. Not without the list:
        // a run that is not in it yet would not count as followed.
        if listed && !within(self.cleaned, now, CLEAN_EVERY) {
            self.cleaned = Some(now);
            self.clean(disk, now, &mut out);
        }
        out
    }

    /// The raw files of an old log go before the log does: a stop in between
    /// then leaves no stream from which the log would be written again.
    fn clean(&mut self, disk: &mut impl Disk, now: SystemTime, out: &mut Vec<String>) {
        let old = |age: Option<Duration>| age.is_some_and(|age| age > MAX_LOG_AGE);
        let held = self.remove_raw(disk, now, old, out);
        let followed = |run: &OsStr| self.runs.get(run).is_some_and(|run| !run.ended);
        let cleaned = clean_but(&self.logs, now, MAX_LOG_AGE, MAX_LOG_BYTES, followed, &held);
        if let Err(error) = cleaned {
            self.said.once(format!("cannot clean: {error}"), out);
        }
        self.remove_raw(disk, now, |age| age.is_none(), out);
    }

    /// Removes the raw files of each ended run whose log is `due` by its age,
    /// which is `None` if the log is not there. Gives the runs where that
    /// failed.
    fn remove_raw(
        &mut self,
        disk: &mut impl Disk,
        now: SystemTime,
        due: impl Fn(Option<Duration>) -> bool,
        out: &mut Vec<String>,
    ) -> BTreeSet<OsString> {
        let mut failed = BTreeSet::new();
        for (name, run) in self.runs.iter_mut().filter(|(_, run)| run.ended) {
            let removed = log_age(&self.logs.join(name).join(LOG), now).and_then(|age| {
                if due(age) {
                    remove_run(disk, &self.streams.join(name))
                } else {
                    Ok(())
                }
            });
            if let Err(error) = removed {
                failed.insert(name.clone());
                let message = format!("run {name:?}: cannot remove the raw output: {error}");
                run.said.once(message, out);
            }
        }
        failed
    }

    /// Adds the run folders that have an `about.json` and are not known.
    fn find(&mut self) -> io::Result<()> {
        for entry in fs::read_dir(&self.streams)? {
            let name = entry?.file_name();
            if self.runs.contains_key(&name) {
                continue;
            }
            let folder = self.streams.join(&name);
            // Any other error is for the follower to report.
            let none = fs::symlink_metadata(folder.join(ABOUT)).is_err_and(|error| {
                matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
            });
            if !none {
                let run = Watched {
                    follower: Follower::new(&folder, &self.logs),
                    failed: None,
                    ended: false,
                    left_alone: false,
                    said: Said::default(),
                };
                self.runs.insert(name, run);
            }
        }
        Ok(())
    }
}

impl Watched {
    /// Whether the run is still to be looked at. Nothing is removed if the runs
    /// could not be `listed`.
    fn look(
        &mut self,
        name: &OsString,
        streams: &Path,
        listed: bool,
        disk: &mut impl Disk,
        now: SystemTime,
        out: &mut Vec<String>,
    ) -> bool {
        let gone = || {
            fs::symlink_metadata(streams.join(name))
                .is_err_and(|error| error.kind() == ErrorKind::NotFound)
        };
        if self.ended || self.left_alone {
            return !gone();
        }
        // A folder that is gone is not waited for.
        if within(self.failed, now, RETRY) && !gone() {
            return true;
        }
        self.failed = None;
        let looked = self.follower.look(disk, now).and_then(|look| {
            if !listed || !self.follower.left_over() {
                return Ok(look);
            }
            remove_run(disk, &streams.join(name)).map(|()| Look::Gone)
        });
        match looked {
            Ok(Look::Going) => true,
            Ok(Look::Ended) => {
                self.ended = true;
                true
            }
            Ok(Look::Gone) => false,
            Ok(Look::LeftAlone) => {
                self.left_alone = true;
                let message = format!(
                    "run {name:?}: the stream does not lead to the last event of the log; \
                     both are left as they are"
                );
                self.said.once(message, out);
                true
            }
            Err(error) => {
                self.failed = Some(now);
                let message = format!("run {name:?}: {error}; trying again every 10 seconds");
                self.said.once(message, out);
                true
            }
        }
    }
}

/// How long ago the log last changed, or `None` if there is nothing at its
/// path. A time after `now` counts as `now`, and so does what is no plain file.
fn log_age(log: &Path, now: SystemTime) -> io::Result<Option<Duration>> {
    let found = match fs::symlink_metadata(log) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        found => found?,
    };
    let changed = if found.is_file() {
        found.modified()?
    } else {
        now
    };
    Ok(Some(now.duration_since(changed).unwrap_or_default()))
}

/// Whether `now` is less than `span` after `then`. A clock that went back is
/// not.
fn within(then: Option<SystemTime>, now: SystemTime, span: Duration) -> bool {
    then.is_some_and(|then| now.duration_since(then).is_ok_and(|since| since < span))
}

/// The system unlocks it when the program ends, however it ends.
fn lock(path: &Path) -> io::Result<File> {
    let file = match create_file(path) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            open_plain(path, OpenOptions::new().write(true))?
        }
        made => made?,
    };
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(io::Error::new(
            ErrorKind::WouldBlock,
            "another writer follows into this folder",
        )),
        Err(TryLockError::Error(error)) => Err(error),
    }
}
