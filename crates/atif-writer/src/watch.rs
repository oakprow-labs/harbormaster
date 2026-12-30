//! Follows every run in `STREAMS` into `LOGS`, and once an hour removes old
//! logs, but none of a run that it still follows. The caller calls [`Watch::look`] about once a second.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use harbormaster_atif::{create_file, open_plain};

use crate::clean::{MAX_LOG_AGE, MAX_LOG_BYTES, clean_but};
use crate::follow::{ABOUT, Disk, Follower, Look};
use crate::log_folder::check_folder;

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
        if let Err(error) = self.find() {
            self.said
                .once(format!("cannot list the runs: {error}"), &mut out);
        }
        self.runs
            .retain(|name, run| run.look(name, &self.streams, disk, now, &mut out));
        // After the runs: what has just ended is counted.
        if !within(self.cleaned, now, CLEAN_EVERY) {
            self.cleaned = Some(now);
            let followed = |run: &OsStr| self.runs.contains_key(run);
            let cleaned = clean_but(&self.logs, now, MAX_LOG_AGE, MAX_LOG_BYTES, followed);
            if let Err(error) = cleaned {
                self.said.once(format!("cannot clean: {error}"), &mut out);
            }
        }
        out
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
    /// Whether the run is still to be looked at.
    fn look(
        &mut self,
        name: &OsString,
        streams: &Path,
        disk: &mut impl Disk,
        now: SystemTime,
        out: &mut Vec<String>,
    ) -> bool {
        let gone = || {
            fs::symlink_metadata(streams.join(name))
                .is_err_and(|error| error.kind() == ErrorKind::NotFound)
        };
        if self.left_alone {
            return !gone();
        }
        // A folder that is gone is not waited for.
        if within(self.failed, now, RETRY) && !gone() {
            return true;
        }
        self.failed = None;
        match self.follower.look(disk, now) {
            Ok(Look::Going) => true,
            Ok(Look::Ended | Look::Gone) => false,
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
