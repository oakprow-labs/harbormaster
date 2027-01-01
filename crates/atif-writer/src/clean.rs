//! Removes old logs. A log that is not ended stays, and nothing is removed
//! through a link.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use harbormaster_atif::open_plain;
use serde_json::Value;

use crate::log_folder::{FLAGS, LOG, check_folder};

/// How long an ended log is kept.
pub const MAX_LOG_AGE: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// The most bytes that all ended logs and their flags may have together.
pub const MAX_LOG_BYTES: u64 = 1 << 30;

/// A log that has not changed for this long counts as ended.
const QUIET: Duration = Duration::from_secs(2 * 24 * 60 * 60);

/// How much of the end of a log is read to find its last line, which is far
/// shorter when it ends a run.
const TAIL: u64 = 1 << 20;

struct Ended {
    folder: PathBuf,
    age: Duration,
    bytes: u64,
    modified: SystemTime,
}

/// Removes the ended logs in `logs` that last changed more than `max_age`
/// before `now`, and then the oldest until all ended logs have at most
/// `max_bytes`. A log is ended if its last whole line ends the main trajectory,
/// or if it has not changed for two days.
///
/// Only the log and its flags are removed, and then the run folder if that left
/// it empty. A log that somebody else removed counts as removed, and one written
/// to since it was looked at stays. A log that cannot be removed does not keep
/// the others; the first such error is returned.
pub fn clean(logs: &Path, now: SystemTime, max_age: Duration, max_bytes: u64) -> io::Result<()> {
    clean_but(logs, now, max_age, max_bytes, |_| false, &BTreeSet::new())
}

/// [`clean`], with two rules for the runs of a watch. The log of a run that is
/// `followed` is neither removed nor counted. The log of a run in
/// `kept_from_age` does not go by age, but is counted and can go by size.
pub(crate) fn clean_but(
    logs: &Path,
    now: SystemTime,
    max_age: Duration,
    max_bytes: u64,
    followed: impl Fn(&OsStr) -> bool,
    kept_from_age: &BTreeSet<OsString>,
) -> io::Result<()> {
    check_folder(logs)?;
    let mut ended = Vec::new();
    let mut failed = None;
    for entry in fs::read_dir(logs)? {
        let entry = entry?;
        if followed(&entry.file_name()) {
            continue;
        }
        match ended_log(entry.path(), now) {
            Ok(found) => ended.extend(found),
            Err(error) => {
                failed.get_or_insert(error);
            }
        }
    }
    ended.sort_by(|a, b| b.age.cmp(&a.age).then_with(|| a.folder.cmp(&b.folder)));
    // Sparse files can report sizes whose sum does not fit in 64 bits.
    let mut total: u128 = ended.iter().map(|log| u128::from(log.bytes)).sum();
    for log in ended {
        if total <= u128::from(max_bytes) {
            if log.age <= max_age {
                break;
            }
            if log
                .folder
                .file_name()
                .is_some_and(|run| kept_from_age.contains(run))
            {
                continue;
            }
        }
        let gone = match remove(&log) {
            Ok(()) => log.bytes,
            // The files can be gone although the folder could not be removed.
            Err(error) => {
                failed.get_or_insert(error);
                log.bytes.saturating_sub(left(&log.folder))
            }
        };
        total -= u128::from(gone);
    }
    failed.map_or(Ok(()), Err)
}

/// The log of this run folder, if it has one that is ended.
fn ended_log(folder: PathBuf, now: SystemTime) -> io::Result<Option<Ended>> {
    // A link, a file, or a folder that others could put links into.
    if check_folder(&folder).is_err() {
        return Ok(None);
    }
    let log = folder.join(LOG);
    let Some(found) = plain(&log)? else {
        return Ok(None);
    };
    let modified = found.modified()?;
    // A time after `now` counts as `now`.
    let age = now.duration_since(modified).unwrap_or_default();
    let run_id = folder.file_name().and_then(|name| name.to_str());
    if age < QUIET {
        let Some(run_id) = run_id else {
            return Ok(None);
        };
        match ends_the_run(&log, run_id) {
            Ok(true) => {}
            Ok(false) => return Ok(None),
            // Removed by somebody else since it was found.
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    let flags = plain(&folder.join(FLAGS))?.map_or(0, |flags| flags.len());
    Ok(Some(Ended {
        bytes: found.len().saturating_add(flags),
        folder,
        age,
        modified,
    }))
}

/// What there is at `path`, if it is a plain file and not a link to one.
pub(crate) fn plain(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(found) => Ok(Some(found).filter(Metadata::is_file)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether the last whole line of the log is the event `end` of the trajectory
/// `run_id`.
fn ends_the_run(log: &Path, run_id: &str) -> io::Result<bool> {
    let mut file = open_plain(log, OpenOptions::new().read(true))?;
    let start = file.metadata()?.len().saturating_sub(TAIL);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    file.take(TAIL).read_to_end(&mut tail)?;
    let mut parts = tail.rsplit(|&byte| byte == b'\n');
    // What follows the last line end is not a whole line.
    parts.next();
    let Some(line) = parts.next() else {
        return Ok(false);
    };
    // Without a line end before it, the line may have begun before `start`.
    if parts.next().is_none() && start > 0 {
        return Ok(false);
    }
    let record: Value = serde_json::from_slice(line).unwrap_or_default();
    Ok(record["type"] == "event"
        && record["trajectory_id"] == run_id
        && record["event"]["event_id"] == "end")
}

fn remove(listed: &Ended) -> io::Result<()> {
    let folder = &listed.folder;
    if let Some(found) = plain(&folder.join(LOG))?
        && found.modified()? != listed.modified
    {
        return Ok(());
    }
    // The log goes last, so a folder that still has files is looked at again.
    for name in [FLAGS, LOG] {
        let file = folder.join(name);
        if plain(&file)?.is_some() {
            unless_gone(fs::remove_file(file))?;
        }
    }
    match unless_gone(fs::remove_dir(folder)) {
        // Something that is not ours keeps the folder.
        Err(error) if error.kind() != ErrorKind::DirectoryNotEmpty => Err(error),
        _ => Ok(()),
    }
}

/// A removal of what somebody else has removed already is done.
pub(crate) fn unless_gone(removal: io::Result<()>) -> io::Result<()> {
    match removal {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// The bytes of the log and its flags that are still there. What cannot be
/// looked at counts as still there.
fn left(folder: &Path) -> u64 {
    [FLAGS, LOG].iter().fold(0, |sum, name| {
        let bytes = match plain(&folder.join(name)) {
            Ok(found) => found.map_or(0, |found| found.len()),
            Err(_) => u64::MAX,
        };
        sum.saturating_add(bytes)
    })
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::time::SystemTime;

    use super::{QUIET, ended_log, remove};
    use crate::log_folder::{FLAGS, LOG};

    // No caller can write to a log between the listing and the removal.
    #[test]
    fn a_log_written_to_after_it_was_listed_stays_with_its_flags() {
        let folder = Path::new(&std::env::temp_dir())
            .join(format!("harbormaster-clean-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(&folder, Permissions::from_mode(0o700)).unwrap();
        fs::write(folder.join(LOG), "quiet").unwrap();
        fs::write(folder.join(FLAGS), "").unwrap();
        let now = SystemTime::now();
        let log = File::options().write(true).open(folder.join(LOG)).unwrap();
        log.set_modified(now - 2 * QUIET).unwrap();
        let listed = ended_log(folder.clone(), now).unwrap().unwrap();
        log.set_modified(now).unwrap();

        remove(&listed).unwrap();

        let kept = folder.join(LOG).exists() && folder.join(FLAGS).exists();
        fs::remove_dir_all(&folder).unwrap();
        assert!(kept);
    }
}
