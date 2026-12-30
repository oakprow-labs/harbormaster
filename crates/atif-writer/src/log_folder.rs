//! `LOGS`, the folder of the logs, with a folder for each run.

use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use harbormaster_atif::create_folder;
pub(crate) use harbormaster_atif::{FLAGS_FILE as FLAGS, LOG_FILE as LOG, check_folder};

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

fn refused(why: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, why)
}
