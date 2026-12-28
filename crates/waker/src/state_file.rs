//! The state on disk. One waker at a time has it, and it is there whole or not at all.
//!
//! Two lines come first: the name and number of the format, and a hash of the rest. A file
//! that is damaged, was edited by hand or is of another format is an error, never an empty
//! state: an empty one would allow starts that have happened already.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::fnv;
use crate::state::State;

const FORMAT: &str = "harbormaster-waker state ";
const NUMBER: &str = "1";

/// Room for the most that is remembered for more than a hundred sessions.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug)]
pub enum StateError {
    /// Another waker has this state file.
    InUse,
    /// The file has a format that this version does not know.
    OtherFormat,
    /// The file is not what a waker wrote.
    Damaged,
    Io(io::Error),
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InUse => write!(f, "another waker uses this state file"),
            Self::OtherFormat => write!(f, "the state file is from another version"),
            Self::Damaged => write!(f, "the state file is damaged"),
            Self::Io(e) => write!(f, "the state file: {e}"),
        }
    }
}

impl std::error::Error for StateError {}

impl From<io::Error> for StateError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// A state file that no other waker can use until this is dropped or the program ends.
#[derive(Debug)]
pub struct StateFile {
    folder: PathBuf,
    path: PathBuf,
    /// While a waker runs, its process id is in this file.
    lock: File,
}

impl StateFile {
    /// Locks the state file at `path`. It need not exist, but its folder must.
    ///
    /// The lock is on a file beside it with `.lock` added to the name, as each write puts a
    /// new file in the place of the state file. The lock file stays.
    pub fn open(path: &Path) -> Result<Self, StateError> {
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
        let folder = match path.parent() {
            Some(folder) if folder != Path::new("") => folder,
            _ => Path::new("."),
        };
        // One file reached by two ways has one lock.
        let folder = fs::canonicalize(folder)?;
        let path = folder.join(name);
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(false);
        let lock = private(&mut options).open(beside(&path, ".lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(StateError::InUse),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        // The id of a waker from before, which may be that of any program by now.
        lock.set_len(0)?;
        Ok(Self { folder, path, lock })
    }

    /// Notes that this process is the waker, so that [`waker_id`] finds it.
    #[cfg(unix)]
    pub(crate) fn sign(&self) -> io::Result<()> {
        (&self.lock).write_all(format!("{}\n", std::process::id()).as_bytes())
    }

    /// The state that was written last; a new one if there never was a file.
    pub fn load(&self) -> Result<State, StateError> {
        read(&self.path)
    }

    /// Writes `state` in place of the last one. When this returns `Ok`, the state is on disk
    /// also if the power fails. After an error either state may be there: start nobody.
    pub fn save(&self, state: &State) -> Result<(), StateError> {
        let bytes = encode(state)?;
        let new = beside(&self.path, ".new");
        // One may be left from a crash. Writing through it could follow a link.
        match fs::remove_file(&new) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        let mut file = private(&mut options).open(&new)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&new, &self.path)?;
        self.sync_folder()?;
        Ok(())
    }

    #[cfg(unix)]
    fn sync_folder(&self) -> io::Result<()> {
        File::open(&self.folder)?.sync_all()
    }

    /// Windows opens no folder as a file, so the rename may be lost if the power fails.
    #[cfg(not(unix))]
    fn sync_folder(&self) -> io::Result<()> {
        fs::metadata(&self.folder).map(|_| ())
    }
}

/// Reads the state file at `path`, also while a waker has it: each write puts a whole new
/// file in its place. A new state if there is no file.
pub fn read(path: &Path) -> Result<State, StateError> {
    match fs::symlink_metadata(path) {
        Ok(found) if !found.is_file() => {
            let kind = io::ErrorKind::InvalidInput;
            return Err(io::Error::new(kind, "it is a link or not a file").into());
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(State::default()),
        Err(e) => return Err(e.into()),
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(StateError::Damaged);
    }
    decode(&bytes)
}

/// Whether a waker, or a command that changes its state, ever had the state file at `path`.
#[cfg(unix)]
pub(crate) fn was_used(path: &Path) -> bool {
    beside(path, ".lock").exists()
}

/// The process id of the waker that had the state file at `path` last. It may be gone.
#[cfg(unix)]
pub(crate) fn waker_id(path: &Path) -> Option<u32> {
    let text = fs::read_to_string(beside(path, ".lock")).ok()?;
    text.strip_suffix('\n')?.parse().ok()
}

/// Only this user can read a new file.
#[cfg(unix)]
pub(crate) fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600)
}

#[cfg(not(unix))]
pub(crate) fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

fn beside(path: &Path, ending: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(ending);
    name.into()
}

fn encode(state: &State) -> Result<Vec<u8>, StateError> {
    let mut body = serde_json::to_vec(state).map_err(io::Error::from)?;
    body.push(b'\n');
    let mut bytes = format!("{FORMAT}{NUMBER}\n{}\n", fnv::hash(&body)).into_bytes();
    bytes.append(&mut body);
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Result<State, StateError> {
    let text = std::str::from_utf8(bytes).map_err(|_| StateError::Damaged)?;
    let (format, rest) = text.split_once('\n').ok_or(StateError::Damaged)?;
    let number = format.strip_prefix(FORMAT).ok_or(StateError::Damaged)?;
    if number != NUMBER {
        return Err(StateError::OtherFormat);
    }
    let (hash, body) = rest.split_once('\n').ok_or(StateError::Damaged)?;
    if hash != fnv::hash(body.as_bytes()) {
        return Err(StateError::Damaged);
    }
    serde_json::from_str(body).map_err(|_| StateError::Damaged)
}
