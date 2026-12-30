//! `LOGS`, the folder of the logs, with a folder for each run.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use harbormaster_atif::create_folder;

pub(crate) const LOG: &str = "log.atif-e.jsonl";
pub(crate) const FLAGS: &str = "flags.jsonl";

/// Gives the folder of the run `run_id` in `logs`, and makes it with mode 0700
/// if it is not there. `logs` and a folder that is there have to be real
/// folders that only their owner may write to.
pub fn run_folder(logs: &Path, run_id: &str) -> io::Result<PathBuf> {
    check_folder(logs)?;
    // `a/`, `..` and the like are not the name of a folder of their own.
    if Path::new(run_id).file_name() != Some(OsStr::new(run_id)) {
        return Err(refused("the run id is not a file name"));
    }
    let folder = logs.join(run_id);
    match create_folder(&folder) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => check_folder(&folder)?,
        made => made?,
    }
    Ok(folder)
}

/// Refuses a link, anything that is no folder, and a folder that its group or
/// everybody may write to. Whose it is cannot be asked without a new
/// dependency.
pub(crate) fn check_folder(path: &Path) -> io::Result<()> {
    // Put together anew: `link/` would be the folder that the link leads to.
    let path: PathBuf = path.components().collect();
    let found = fs::symlink_metadata(path)?;
    if !found.is_dir() {
        return Err(refused("not a folder"));
    }
    if found.permissions().mode() & 0o022 != 0 {
        return Err(refused("others can write to the folder"));
    }
    Ok(())
}

fn refused(why: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, why)
}
