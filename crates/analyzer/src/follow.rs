//! Follows every log in `LOGS`. The caller calls [`Follow::look`] about once a
//! second.
//!
//! Between two looks no log is open and no line of one is held, only what the
//! rules remember.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Cursor, ErrorKind, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use harbormaster_atif::{
    Entry, FLAGS_FILE, LOG_FILE, MAX_LINE_BYTES, ReadError, Reader, check_folder, create_file,
    open_plain,
};
use serde::Serialize;

use crate::flags_file::{self, Refused};
use crate::{Flag, Kind, Rules};

/// The file in `LOGS` that the one follower holds locked.
const LOCK: &str = "analyzer.lock";
/// The most that is read of one log in one look, so that a large log does not
/// hold up the others. A line that is longer is read in one piece.
const TURN: u64 = 4 << 20;
/// The longest id of a run or an event that is printed.
const MAX_ID: usize = 100;
const CANNOT_READ: &str = "cannot read its log";

/// The one follower of a `LOGS` folder.
pub struct Follow {
    logs: PathBuf,
    /// Locked for as long as this lives.
    _lock: File,
    runs: BTreeMap<OsString, Run>,
    said: Vec<&'static str>,
}

#[derive(Default)]
struct Run {
    /// Gone once the run is done.
    reading: Option<Reading>,
    /// Flags that are printed and not yet in the file.
    unwritten: Vec<Flag>,
    printed: Vec<Kind>,
    done: bool,
    done_written: bool,
    /// Its flags file is not ours.
    left_alone: bool,
    said: Vec<&'static str>,
}

struct Reading {
    reader: Reader<Cursor<Vec<u8>>>,
    rules: Rules,
    /// The device, inode number and creation time of the file that was read.
    file: Option<(u64, u64, Option<SystemTime>)>,
    /// The bytes of the log that are read.
    at: u64,
    /// The last of those bytes ended no line.
    mid_line: bool,
    /// The length and time of change of the log when it had no further whole
    /// line.
    waiting: Option<(u64, Option<SystemTime>)>,
    /// It is not an ATIF 2 events log.
    refused: bool,
}

impl Reading {
    fn new() -> Self {
        Self {
            reader: Reader::new(Cursor::default()),
            rules: Rules::new(),
            file: None,
            at: 0,
            mid_line: false,
            waiting: None,
            refused: false,
        }
    }
}

/// Adds the message if it has not been said before. All messages are our own
/// words, so only a few different ones exist.
fn once(said: &mut Vec<&'static str>, what: &'static str, of: &str, out: &mut Vec<String>) {
    if !said.contains(&what) {
        said.push(what);
        out.push(format!("{of}{what}"));
    }
}

/// Whether a text of a log or a folder name is safe to print as it is: it
/// cannot hold a path, a command or a sentence.
fn is_plain(text: &str, marks: &[u8]) -> bool {
    (1..=MAX_ID).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || marks.contains(&byte))
}

fn is_run_id(text: &str) -> bool {
    is_plain(text, b"._:-")
}

/// The writer numbers the events of one line with `#`.
fn is_event_id(text: &str) -> bool {
    is_plain(text, b"._:-#")
}

impl Follow {
    /// Takes the lock of `logs`, which has to be a real folder that only its
    /// owner may write to.
    pub fn open(logs: &Path) -> io::Result<Self> {
        check_folder(logs)?;
        Ok(Self {
            logs: logs.to_owned(),
            _lock: lock(&logs.join(LOCK))?,
            runs: BTreeMap::new(),
            said: Vec::new(),
        })
    }

    /// Reads once what every log that is not done has gained. `print` gets one
    /// line of JSON for each new flag, before the flag is added to its file.
    /// The result is for standard error. Neither holds text of a log.
    pub fn look(&mut self, mut print: impl FnMut(&str)) -> Vec<String> {
        let mut messages = Vec::new();
        if check_folder(&self.logs).is_err() {
            let what = "cannot use LOGS";
            once(&mut self.said, what, "", &mut messages);
            return messages;
        }
        if self.find(&mut messages).is_err() {
            let what = "cannot list the runs";
            once(&mut self.said, what, "", &mut messages);
        }
        for (name, run) in &mut self.runs {
            if let Some(name) = name.to_str() {
                run.look(name, &self.logs.join(name), &mut print, &mut messages);
            }
        }
        messages
    }

    /// Adds the new run folders and forgets those that are gone.
    fn find(&mut self, messages: &mut Vec<String>) -> io::Result<()> {
        let names = fs::read_dir(&self.logs)?.filter_map(|entry| {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => return Some(Err(error)),
            };
            // Not a link to a folder.
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                return None;
            }
            let name = entry.file_name();
            if !name.to_str().is_some_and(is_run_id) {
                let what = "a folder with a name that is no run id is skipped";
                once(&mut self.said, what, "", messages);
                return None;
            }
            Some(Ok(name))
        });
        renew(&mut self.runs, names)
    }
}

/// Makes `runs` hold the runs of these names. It changes nothing if the
/// names cannot all be listed.
fn renew<T: Default>(
    runs: &mut BTreeMap<OsString, T>,
    names: impl Iterator<Item = io::Result<OsString>>,
) -> io::Result<()> {
    let names = names.collect::<io::Result<BTreeSet<_>>>()?;
    runs.retain(|name, _| names.contains(name));
    for name in names {
        runs.entry(name).or_default();
    }
    Ok(())
}

impl Run {
    fn look(
        &mut self,
        name: &str,
        folder: &Path,
        print: &mut dyn FnMut(&str),
        messages: &mut Vec<String>,
    ) {
        if self.left_alone || (self.done && self.done_written) {
            return;
        }
        let of = format!("run {name}: ");
        if let Err(error) = check_folder(folder) {
            // One that is gone is forgotten at the next look.
            if error.kind() != ErrorKind::NotFound {
                let what = "others can write to its folder";
                once(&mut self.said, what, &of, messages);
            }
            return;
        }
        let flags = folder.join(FLAGS_FILE);
        if self.reading.is_none() && !self.done {
            match flags_file::read(&flags) {
                Ok(there) => {
                    if there.unfinished {
                        // A failure shows at the next addition.
                        let _ = flags_file::add(&flags, &[], false);
                    }
                    (self.done, self.done_written) = (there.done, there.done);
                    self.printed = there.flags;
                }
                // Flags are printed all the same, and written when it works.
                Err(Refused::Io) => {}
                Err(Refused::Foreign) => return self.leave_alone(&of, messages),
            }
            if self.done {
                return;
            }
            self.reading = Some(Reading::new());
        }
        if let Some(reading) = &mut self.reading {
            let mut raised = Vec::new();
            match reading.read(name, &folder.join(LOG_FILE), &mut raised) {
                Ok(done) => self.done = done,
                Err(what) => once(&mut self.said, what, &of, messages),
            }
            for flag in raised {
                self.print(name, flag, print);
            }
        }
        if self.done {
            self.reading = None;
        }
        if self.unwritten.is_empty() && !self.done {
            return;
        }
        match flags_file::add(&flags, &self.unwritten, self.done) {
            Ok(()) => {
                self.unwritten.clear();
                self.done_written = self.done;
            }
            Err(Refused::Io) => {
                let what = "cannot write its flags; trying again";
                once(&mut self.said, what, &of, messages);
            }
            Err(Refused::Foreign) => self.leave_alone(&of, messages),
        }
    }

    fn leave_alone(&mut self, of: &str, messages: &mut Vec<String>) {
        self.left_alone = true;
        self.reading = None;
        let what = "its flags file is not of this format; both are left as they are";
        once(&mut self.said, what, of, messages);
    }

    /// Takes a flag that has not been printed or written before.
    fn print(&mut self, name: &str, mut flag: Flag, print: &mut dyn FnMut(&str)) {
        if self.printed.contains(&flag.flag) {
            return;
        }
        self.printed.push(flag.flag);
        // The run is named by its folder, not by what its log says.
        flag.run = Some(name.to_owned());

        #[derive(Serialize)]
        struct Line<'a> {
            flag: Kind,
            run: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            event_id: Option<&'a str>,
            count: u64,
        }
        let line = Line {
            flag: flag.flag,
            run: name,
            event_id: flag
                .event_id
                .as_deref()
                .filter(|id| flag.whole_event_id && is_event_id(id)),
            count: flag.count,
        };
        // Text and numbers only, so this cannot fail.
        if let Ok(line) = serde_json::to_string(&line) {
            print(&line);
        }
        self.unwritten.push(flag);
    }
}

impl Reading {
    /// Takes the next part of the log; true once its main trajectory, which is
    /// named `run`, has ended. The error says in our words what is wrong.
    fn read(
        &mut self,
        run: &str,
        log: &Path,
        raised: &mut Vec<Flag>,
    ) -> Result<bool, &'static str> {
        let found = match fs::symlink_metadata(log) {
            Ok(found) if found.is_file() => found,
            Ok(_) => return Err("its log is not a plain file"),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                *self = Self::new();
                return Ok(false);
            }
            Err(_) => return Err(CANNOT_READ),
        };
        let length = found.len();
        let seen = (length, found.modified().ok());
        // A new file can get the inode number of a removed one.
        let file = (found.dev(), found.ino(), found.created().ok());
        if length < self.at || self.file.is_some_and(|read| read != file) {
            *self = Self::new();
        }
        self.file = Some(file);
        if self.refused || length == self.at || self.waiting == Some(seen) {
            return Ok(false);
        }
        let Some(part) = self.next_part(log, length).map_err(|_| CANNOT_READ)? else {
            self.waiting = Some(seen);
            return Ok(false);
        };
        self.waiting = None;
        self.at += part.len() as u64;
        self.mid_line = !part.ends_with(b"\n");
        *self.reader.get_mut() = Cursor::new(part);
        let done = self.apply(run, raised);
        // Nothing of the log is held until the next look.
        *self.reader.get_mut() = Cursor::default();
        done
    }

    fn apply(&mut self, run: &str, raised: &mut Vec<Flag>) -> Result<bool, &'static str> {
        loop {
            match self.reader.next_entry() {
                Ok(Some(entry)) => {
                    raised.extend(self.rules.take(&entry));
                    if ends(&entry, run) {
                        // What the reader has to say of the end itself.
                        if let Ok(Some(next @ Entry::TooDeep { .. })) = self.reader.next_entry() {
                            raised.extend(self.rules.take(&next));
                        }
                        return Ok(true);
                    }
                }
                Ok(None) => return Ok(false),
                Err(ReadError::NotAtif(_)) => {
                    self.refused = true;
                    return Err("its log is not an ATIF 2 events log");
                }
                Err(_) => return Err(CANNOT_READ),
            }
        }
    }

    /// The next whole lines: at most [`TURN`] bytes, or up to the first line
    /// end after that. A part that ends no line is of a line over the limit,
    /// which the reader does not hold. `None` while the last line has not
    /// ended.
    fn next_part(&self, log: &Path, length: u64) -> io::Result<Option<Vec<u8>>> {
        let mut file = open_plain(log, OpenOptions::new().read(true))?;
        file.seek(SeekFrom::Start(self.at))?;
        let mut part = Vec::new();
        let left = length - self.at;
        (&mut file).take(left.min(TURN)).read_to_end(&mut part)?;
        let line_end = |&byte: &u8| byte == b'\n';
        let mut end = part.iter().rposition(line_end);
        if end.is_none() && left > TURN {
            let more = left.min(MAX_LINE_BYTES as u64 + 1) - TURN;
            file.take(more).read_to_end(&mut part)?;
            end = part.iter().position(line_end);
        }
        match end {
            Some(end) => part.truncate(end + 1),
            None if self.mid_line || part.len() > MAX_LINE_BYTES => {}
            None => return Ok(None),
        }
        Ok(Some(part))
    }
}

fn ends(entry: &Entry, run: &str) -> bool {
    matches!(entry, Entry::Event { trajectory_id, event }
        if trajectory_id.as_deref() == Some(run) && event.event_id.as_deref() == Some("end"))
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
            "another analyzer follows this folder",
        )),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A listing that fails part way cannot be made from outside.
    #[test]
    fn a_listing_that_fails_part_way_changes_no_run() {
        let mut runs = BTreeMap::from([(OsString::from("a"), 1), (OsString::from("b"), 2)]);
        let before = runs.clone();
        let names = [
            Ok(OsString::from("a")),
            Err(io::Error::other("the listing fails")),
        ];

        assert!(renew(&mut runs, names.into_iter()).is_err());

        assert_eq!(runs, before);
    }

    /// Which parts are taken cannot be seen from outside: a part that is left
    /// is only read again.
    #[test]
    fn the_unfinished_rest_of_a_long_line_is_taken() {
        let log = std::env::temp_dir().join(format!("follow-rest-{}", std::process::id()));
        fs::write(&log, "rest").unwrap();
        let mut reading = Reading::new();
        let whole_line_wanted = reading.next_part(&log, 4).unwrap();
        reading.mid_line = true;

        let rest = reading.next_part(&log, 4).unwrap();

        fs::remove_file(&log).unwrap();
        assert_eq!(whole_line_wanted, None);
        assert_eq!(rest, Some(b"rest".to_vec()));
    }
}
