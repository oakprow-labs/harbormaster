//! The stream of a run: what the agent prints, kept for other programs to read, in a folder
//! of its own in `streams`. Its errors go to the output log as ever, over a socket that
//! also takes the word to begin.
//!
//! All streams together have a limit. Before a run, the oldest folders of runs that are
//! over go until one more fits.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use harbormaster_atif::{About, End, Outcome, create_file, create_folder};

use crate::agent;

/// The most that is kept of one stream.
pub(crate) const MOST_STREAM: usize = 32 << 20;

/// The most that all runs together may have in `streams`.
const MOST_ALL: u64 = 256 << 20;

/// The most run folders there may be.
const MOST_FOLDERS: usize = 100;

const ABOUT: &str = "about.json";
const STREAM: &str = "stream.jsonl";
const END: &str = "end.json";
/// `end.json` until it is whole.
const END_NEW: &str = "end.json.new";
/// The only names that are ever removed from a run folder.
const NAMES: [&str; 4] = [ABOUT, STREAM, END, END_NEW];

/// What a run that keeps its stream needs beyond any other.
pub(crate) struct RunStream {
    pub(crate) folder: PathBuf,
    /// Where the standard output goes.
    pub(crate) file: File,
    /// For the word to begin.
    pub(crate) word: UnixStream,
    /// The same end of the socket, for the errors of the agent.
    pub(crate) errors: tokio::net::UnixStream,
    /// The end that the run gets.
    pub(crate) theirs: UnixStream,
}

impl RunStream {
    /// Makes the stream file in a folder that is there.
    pub(crate) fn in_folder(folder: &Path) -> io::Result<Self> {
        let file = create_file(&folder.join(STREAM))?;
        let (word, theirs) = UnixStream::pair()?;
        word.set_nonblocking(true)?;
        let errors = tokio::net::UnixStream::from_std(word.try_clone()?)?;
        Ok(Self {
            folder: folder.to_owned(),
            file,
            word,
            errors,
            theirs,
        })
    }
}

/// The name of the folder of the run of `session` that started at `started`.
pub(crate) fn run_id(session: &str, started: i64) -> String {
    format!("{}-{started}", agent::file_name(session))
}

/// Writes how the run of this folder ended, whole or not at all. A folder that is gone, or
/// that is a link or a file by now, gets nothing. An end that nobody saw does not replace
/// one that is there.
pub(crate) fn write_end(folder: &Path, end: &End) -> io::Result<()> {
    match fs::symlink_metadata(folder) {
        Ok(there) if !there.is_dir() => return Ok(()),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let to = folder.join(END);
    if end.outcome == Outcome::Lost && fs::symlink_metadata(&to).is_ok() {
        return Ok(());
    }
    let new = folder.join(END_NEW);
    // What a waker left that died while it wrote.
    let _ = fs::remove_file(&new);
    let written = create_file(&new)
        .and_then(|mut file| {
            file.write_all(&end.to_json()?)?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&new, to));
    match written {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(new);
            Err(e)
        }
        Ok(()) => Ok(()),
    }
}

/// Makes the folder of a run in `streams`, after room for it. `going` has the names of the
/// folders of the runs that are not over.
pub(crate) fn open(
    streams: &Path,
    state: &Path,
    about: &About,
    going: &BTreeSet<String>,
) -> io::Result<RunStream> {
    if is_within(streams, state) {
        return Err(io::Error::other("`streams` is in the folder of the state"));
    }
    make_room(streams, going)?;
    let folder = streams.join(&about.run_id);
    create_folder(&folder)?;
    let stream = RunStream::in_folder(&folder).and_then(|stream| {
        // After the stream file, so that who finds this finds that too.
        create_file(&folder.join(ABOUT))?.write_all(&about.to_json()?)?;
        Ok(stream)
    });
    if stream.is_err() {
        remove(&folder);
    }
    stream
}

/// Whether `path` is `folder` or lies in it, by their real names. A part that is not there
/// yet is taken as it is written.
pub(crate) fn is_within(path: &Path, folder: &Path) -> bool {
    let real = |path: &Path| {
        let real = path.ancestors().find_map(|there| {
            let real = fs::canonicalize(there).ok()?;
            Some(real.join(path.strip_prefix(there).ok()?))
        });
        real.unwrap_or_else(|| path.to_owned())
    };
    real(path).starts_with(real(folder))
}

/// A run folder that may be removed.
struct Over {
    started: u64,
    path: PathBuf,
    bytes: u64,
}

/// Removes the oldest folders of runs that are over until one more run fits. Folders with
/// other names, and links, are neither counted nor touched.
fn make_room(streams: &Path, going: &BTreeSet<String>) -> io::Result<()> {
    let most_of_one = MOST_STREAM as u64;
    let (mut count, mut total) = (0, 0);
    let mut over = Vec::new();
    for entry in fs::read_dir(streams)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((name, started)) = name.to_str().and_then(|n| Some((n, started(n)?))) else {
            continue;
        };
        // The type of the entry itself: a link is no folder.
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        let mut bytes = size(&path);
        count += 1;
        if going.contains(name) {
            // It may still grow.
            bytes = bytes.max(most_of_one);
        } else {
            over.push(Over {
                started,
                path,
                bytes,
            });
        }
        total += bytes;
    }
    over.sort_by_key(|folder| folder.started);
    let mut oldest = over.into_iter();
    while count >= MOST_FOLDERS || total + most_of_one > MOST_ALL {
        let Some(folder) = oldest.next() else {
            return Err(io::Error::other("there is no room for one more stream"));
        };
        total -= folder.bytes;
        if remove(&folder.path) {
            count -= 1;
        } else {
            total += size(&folder.path);
        }
    }
    Ok(())
}

/// When the run of a folder with this name started, if it is the name of a run folder:
/// `<session>-<hash>-<Unix seconds>`.
fn started(name: &str) -> Option<u64> {
    let (rest, seconds) = name.rsplit_once('-')?;
    let (_, hash) = rest.rsplit_once('-')?;
    let is_hash = hash.len() == 32 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    let is_number = seconds.bytes().all(|b| b.is_ascii_digit());
    (is_hash && is_number).then(|| seconds.parse().ok())?
}

/// The bytes in the files of a run folder that could be removed. No file counts as more
/// than all streams may have together, so that no sum of sizes can overflow.
fn size(folder: &Path) -> u64 {
    let files = NAMES.iter().filter_map(|name| plain(&folder.join(name)));
    files.map(|file| file.len().min(MOST_ALL)).sum()
}

/// What there is at `path`, if it is a plain file and not a link to one.
fn plain(path: &Path) -> Option<fs::Metadata> {
    fs::symlink_metadata(path)
        .ok()
        .filter(fs::Metadata::is_file)
}

/// Removes the files of a run folder that have the names a run gives them, and then the
/// folder if that left it empty. False if the folder is still there.
pub(crate) fn remove(folder: &Path) -> bool {
    for name in NAMES {
        let file = folder.join(name);
        if plain(&file).is_some() {
            // What stays keeps the folder, which the caller learns.
            let _ = fs::remove_file(file);
        }
    }
    match fs::remove_dir(folder) {
        Ok(()) => true,
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    use super::*;

    /// No run of the waker can be made to fail there, so the folder is opened from here.
    #[tokio::test]
    async fn an_error_after_the_run_folder_was_made_leaves_no_folder() {
        let name = format!("harbormaster-waker-streams-{}", std::process::id());
        let root = env::temp_dir().join(name);
        let (streams, state) = (root.join("streams"), root.join("state"));
        fs::create_dir_all(&streams).unwrap();
        let about = About {
            run_id: "run".to_owned(),
            session: "pc/alice".to_owned(),
            stream: "claude".to_owned(),
            // `about.json` cannot hold a name that is not UTF-8.
            work_folder: PathBuf::from(OsStr::from_bytes(b"\xff")),
            started: 0,
            latest_end: 0,
            task: None,
            note: None,
        };
        let error = open(&streams, &state, &about, &BTreeSet::new()).err();
        let left = fs::read_dir(&streams).unwrap().count();
        fs::remove_dir_all(&root).unwrap();
        assert!(error.is_some_and(|e| e.to_string().contains("UTF-8")));
        assert_eq!(left, 0);
    }
}
