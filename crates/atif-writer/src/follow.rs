//! Writes the log of one run while it goes on. Nothing is kept of where it
//! stopped: after a stop or an error the stream is translated again from its
//! start, and the log goes on after its last event.
//!
//! Following a run removes nothing: its raw files stay beside the ended log,
//! which leaves out and cuts things. [`remove_run`] removes them.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use harbormaster_atif::{
    About, End, Event, Line, Lines, MAX_LINE_BYTES, Outcome, Writer, create_file, open_plain,
};
use serde_json::Value;

use crate::claude::{self, Run, Translator};
use crate::clean::{plain, unless_gone};
use crate::log_folder::{LOG, check_folder, run_folder};
use crate::text_time;

/// The most bytes of one log.
const MAX_LOG_SIZE: u64 = 32 << 20;
/// Of those, what is kept for the event that says the log is full and for the
/// end.
const KEPT: u64 = 8 << 10;
/// A run without an end is lost this long after the latest time it had.
const LOST_AFTER: u64 = 5 * 60;
/// Far over what `about.json` or `end.json` holds.
const MAX_RUN_FILE: u64 = 64 << 10;

pub(crate) const ABOUT: &str = "about.json";
const STREAM: &str = "stream.jsonl";
const END: &str = "end.json";
/// What is removed from a run folder. `about.json` goes last: a folder that
/// still has it says which run it is, so a removal can be taken up again.
const RUN_FILES: [&str; 4] = [STREAM, END, "end.json.new", ABOUT];

/// How a log is put on the disk. [`OsDisk`] does it; a test can fail instead.
pub trait Disk {
    fn write(&mut self, file: &mut File, bytes: &[u8]) -> io::Result<()>;
    /// Returns once a file or a folder is on the disk.
    fn sync(&mut self, file: &File) -> io::Result<()>;
    /// Removes a file of a run.
    fn remove(&mut self, file: &Path) -> io::Result<()> {
        fs::remove_file(file)
    }
}

/// The file system.
pub struct OsDisk;

impl Disk for OsDisk {
    fn write(&mut self, file: &mut File, bytes: &[u8]) -> io::Result<()> {
        file.write_all(bytes)
    }

    fn sync(&mut self, file: &File) -> io::Result<()> {
        file.sync_all()
    }
}

/// What one look at a run found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// The run is not over, or its folder is not ready.
    Going,
    /// The log is ended, written and synced. The files of the run stay as
    /// they are.
    Ended,
    /// There is no run folder.
    Gone,
    /// The log is not what the stream leads to. Both stay as they are.
    LeftAlone,
}

/// Follows the run of one folder into `LOGS/<run id>/log.atif-e.jsonl`, where
/// the run id is the name of the folder. Only one may follow a run at a time.
pub struct Follower {
    raw: PathBuf,
    logs: PathBuf,
    max_log: u64,
    /// `None` until the first look, and again after an error.
    open: Option<Open>,
    left_alone: bool,
    /// The run is over by the time in its `about.json`, and has no stream and
    /// no log.
    left_over: bool,
    /// The ended log could not be put on the disk.
    unsynced: bool,
}

/// A run whose stream and log are open.
struct Open {
    stream: File,
    lines: Lines<File>,
    /// The most bytes the stream has had.
    length: u64,
    latest_end: u64,
    translator: Translator,
    log: Log,
}

struct Log {
    writer: Writer<Vec<u8>>,
    file: File,
    length: u64,
    max: u64,
    full: bool,
    /// The last event that was in the log when it was opened, until the
    /// stream has led to it.
    after: Option<Last>,
}

enum Started {
    Open(Box<Open>),
    Look(Look),
}

impl Follower {
    pub fn new(raw_folder: &Path, logs: &Path) -> Self {
        Self {
            raw: raw_folder.to_owned(),
            logs: logs.to_owned(),
            max_log: MAX_LOG_SIZE,
            open: None,
            left_alone: false,
            left_over: false,
            unsynced: false,
        }
    }

    /// Another limit of the log than 32 MiB. The last 8 KiB of it are kept for
    /// the event that says it is full and for the end.
    pub fn max_log(mut self, bytes: u64) -> Self {
        self.max_log = bytes;
        self
    }

    /// Whether the last look found that a removal of the raw files of this run
    /// stopped half way, so that it can be finished.
    pub(crate) fn left_over(&self) -> bool {
        self.left_over
    }

    /// Appends what the stream has gained since the last look, and ends the log
    /// once the run is over. After an error the next look starts again from
    /// what is on the disk.
    ///
    /// A log found already ended is synced and not written. Only after this
    /// follower failed to sync it is it written over itself first.
    pub fn look(&mut self, disk: &mut impl Disk, now: SystemTime) -> io::Result<Look> {
        if self.left_alone {
            return Ok(Look::LeftAlone);
        }
        let mut open = match self.open.take() {
            Some(open) => open,
            None => match self.start(disk, now)? {
                Started::Open(open) => *open,
                Started::Look(look) => {
                    self.left_alone = look == Look::LeftAlone;
                    return Ok(look);
                }
            },
        };
        let look = open.read(&self.raw, disk, now)?;
        match look {
            Look::Going => self.open = Some(open),
            Look::Ended => {
                let folder = run_folder(&self.logs, open.translator.trajectory_id())?;
                self.settle(disk, &folder)?;
            }
            Look::LeftAlone => self.left_alone = true,
            Look::Gone => {}
        }
        Ok(look)
    }

    fn settle(&mut self, disk: &mut impl Disk, folder: &Path) -> io::Result<()> {
        let settled = settle(disk, folder, &self.logs, self.unsynced);
        self.unsynced = settled.is_err();
        settled
    }

    /// Opens the stream and the log, and cuts an unfinished line off the log.
    fn start(&mut self, disk: &mut impl Disk, now: SystemTime) -> io::Result<Started> {
        let waiting = Ok(Started::Look(Look::Going));
        self.left_over = false;
        match check_folder(&self.raw) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Ok(Started::Look(Look::Gone));
            }
            checked => checked?,
        }
        let about = read_small(&self.raw.join(ABOUT))?;
        let about = match about.map(|bytes| About::from_json(&bytes)) {
            // It is being written.
            Some(Err(error)) if error.kind() == ErrorKind::UnexpectedEof => return waiting,
            Some(about) => about?,
            None => return waiting,
        };
        let name = self.raw.file_name().and_then(|name| name.to_str());
        if name != Some(&about.run_id) || about.stream != "claude" {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "about.json is not of a Claude run of this folder",
            ));
        }
        let folder = run_folder(&self.logs, &about.run_id)?;
        let path = folder.join(LOG);
        let there = plain(&path)?.is_some();
        let found = if there {
            scan(open_plain(&path, OpenOptions::new().read(true))?)?
        } else {
            Found::default()
        };
        if found.foreign {
            return Ok(Started::Look(Look::LeftAlone));
        }
        let ended = found
            .last
            .as_ref()
            .is_some_and(|last| last.trajectory == about.run_id && last.id == "end");
        if ended {
            self.settle(disk, &folder)?;
            return Ok(Started::Look(Look::Ended));
        }
        let stream = self.raw.join(STREAM);
        if plain(&stream)?.is_none() {
            self.left_over = !there && is_lost(about.latest_end, now);
            return waiting;
        }
        let stream = open_plain(&stream, OpenOptions::new().read(true))?;
        let file = if there {
            let file = open_plain(&path, OpenOptions::new().append(true))?;
            // Also without a change of length this would renew the file time.
            if file.metadata()?.len() > found.whole {
                file.set_len(found.whole)?;
            }
            file
        } else {
            create_file(&path)?
        };
        let mut translator = Translator::new(Run {
            id: about.run_id,
            session: about.session,
            task: about.task,
        });
        let writer = Writer::new(Vec::new(), &text_time(now))?;
        let mut log = Log {
            writer,
            file,
            length: found.whole,
            max: self.max_log,
            full: false,
            after: None,
        };
        let meta = std::mem::take(log.writer.get_mut());
        if found.whole == 0 {
            log.append(disk, &meta)?;
        }
        translator.follow(found.last.as_ref().map(|last| last.time.clone()));
        if let Some(last) = found.last {
            if last.trajectory == translator.trajectory_id() && last.id == "cut" {
                log.full = true;
                // Counted as before; the event is in the log already.
                translator.limit(&text_time(now));
            } else {
                log.after = Some(last);
            }
        }
        Ok(Started::Open(Box::new(Open {
            lines: Lines::new(stream.try_clone()?, claude::MAX_LINE),
            stream,
            length: 0,
            latest_end: about.latest_end,
            translator,
            log,
        })))
    }
}

impl Open {
    fn read(&mut self, raw: &Path, disk: &mut impl Disk, now: SystemTime) -> io::Result<Look> {
        // Looked at before the stream is read: it is written after the last
        // byte of the stream. One that cannot be understood counts as none.
        let end = read_small(&raw.join(END))?.and_then(|bytes| End::from_json(&bytes).ok());
        let lost = is_lost(self.latest_end, now);
        let removed = plain(&raw.join(STREAM))?.is_none();
        // A removed file can still be read, but not one that was made shorter.
        let length = self.stream.metadata()?.len();
        let shorter = length < self.length;
        self.length = self.length.max(length);
        let now = text_time(now);
        while !shorter && let Some(line) = self.lines.next_line()? {
            let fallback = self.log.moment(&now);
            let events = match line {
                Line::Whole { at, bytes } => self.translator.line(bytes, at, &fallback),
                Line::TooLong { at } => self.translator.too_long(at, &fallback),
            };
            self.log
                .put(disk, &mut self.translator, &fallback, events)?;
        }
        if end.is_none() && !lost && !removed && !shorter {
            return Ok(Look::Going);
        }
        let fallback = self.log.moment(&now);
        let mut cut = shorter || (removed && end.is_none());
        let events = match self.lines.unfinished() {
            _ if shorter => Vec::new(),
            Some(Line::Whole { bytes, .. }) if claude::is_part(bytes) => {
                cut = true;
                Vec::new()
            }
            Some(Line::Whole { at, bytes }) => self.translator.line(bytes, at, &fallback),
            Some(Line::TooLong { at }) => self.translator.too_long(at, &fallback),
            None => Vec::new(),
        };
        self.log
            .put(disk, &mut self.translator, &fallback, events)?;
        let outcome = match &end {
            Some(end) => Some(end.outcome),
            None => lost.then_some(Outcome::Lost),
        };
        cut |= end.is_some_and(|end| end.cut);
        let fallback = self.log.moment(&now);
        let events = self.translator.finish(outcome, cut, &fallback);
        self.log
            .put(disk, &mut self.translator, &fallback, events)?;
        Ok(if self.log.after.is_some() {
            Look::LeftAlone
        } else {
            Look::Ended
        })
    }
}

/// Whether a run without an end is lost by now.
fn is_lost(latest_end: u64, now: SystemTime) -> bool {
    let seconds = now.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
    seconds.as_secs() >= latest_end.saturating_add(LOST_AFTER)
}

impl Log {
    /// The moment of reading for a line without a time of its own. While the
    /// stream leads to what is in the log, it is when that was written, so that
    /// reading it again moves no later event.
    fn moment(&self, now: &str) -> String {
        let written = self.after.as_ref().map(|last| last.time.as_str());
        written.unwrap_or(now).to_owned()
    }

    /// Appends the events that the log does not have yet, as far as it has
    /// room. The end of the main trajectory always goes in.
    fn put(
        &mut self,
        disk: &mut impl Disk,
        translator: &mut Translator,
        fallback: &str,
        events: Vec<(String, Event)>,
    ) -> io::Result<()> {
        for (trajectory, mut event) in events {
            if let Some(last) = &self.after {
                if last.trajectory == trajectory && event.event_id.as_ref() == Some(&last.id) {
                    self.after = None;
                }
                continue;
            }
            let end = trajectory == translator.trajectory_id()
                && event.event_id.as_deref() == Some("end");
            if self.full && !end {
                continue;
            }
            if end {
                translator.recount(&mut event);
            }
            let line = self.line(&trajectory, &event)?;
            let room = self.max.saturating_sub(KEPT);
            if !end && self.length + line.len() as u64 > room {
                self.full = true;
                let (trajectory, event) = translator.limit(fallback);
                let line = self.line(&trajectory, &event)?;
                self.append(disk, &line)?;
            } else {
                self.append(disk, &line)?;
            }
        }
        Ok(())
    }

    fn line(&mut self, trajectory: &str, event: &Event) -> io::Result<Vec<u8>> {
        self.writer.event(trajectory, event)?;
        Ok(std::mem::take(self.writer.get_mut()))
    }

    fn append(&mut self, disk: &mut impl Disk, line: &[u8]) -> io::Result<()> {
        disk.write(&mut self.file, line)?;
        self.length += line.len() as u64;
        Ok(())
    }
}

/// Puts an ended log and the folders that lead to it on the disk. With `again`
/// the log is written over itself first, for after a sync that failed the next
/// one can succeed although the bytes never reached the disk.
fn settle(disk: &mut impl Disk, folder: &Path, logs: &Path, again: bool) -> io::Result<()> {
    let path = folder.join(LOG);
    let mut file = open_plain(&path, OpenOptions::new().read(true).write(true))?;
    if again {
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        file.rewind()?;
        disk.write(&mut file, &bytes)?;
    }
    disk.sync(&file)?;
    disk.sync(&File::open(folder)?)?;
    disk.sync(&File::open(logs)?)
}

/// Removes the files of the run in `raw`, and then the folder if that left it
/// empty. Other files stay. A removal that stopped half way can be run again,
/// and a folder that is not there counts as removed.
///
/// It does not ask whether the run is over or its log is written: that is for
/// the caller.
pub fn remove_run(disk: &mut impl Disk, raw: &Path) -> io::Result<()> {
    match check_folder(raw) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        checked => checked?,
    }
    for name in RUN_FILES {
        let file = raw.join(name);
        if plain(&file)?.is_some() {
            unless_gone(disk.remove(&file))?;
        }
    }
    match unless_gone(fs::remove_dir(raw)) {
        Err(error) if error.kind() != ErrorKind::DirectoryNotEmpty => Err(error),
        _ => Ok(()),
    }
}

/// The bytes of a small plain file, if there is one.
fn read_small(path: &Path) -> io::Result<Option<Vec<u8>>> {
    if plain(path)?.is_none() {
        return Ok(None);
    }
    let file = match open_plain(path, OpenOptions::new().read(true)) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    let mut bytes = Vec::new();
    file.take(MAX_RUN_FILE).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// What a log holds already.
#[derive(Default)]
struct Found {
    /// The bytes of its whole lines.
    whole: u64,
    last: Option<Last>,
    /// Its last whole line is no record that this writer writes.
    foreign: bool,
}

struct Last {
    trajectory: String,
    id: String,
    time: String,
}

fn scan(file: File) -> io::Result<Found> {
    let mut lines = Lines::new(file, MAX_LINE_BYTES);
    let mut found = Found::default();
    let mut last = Vec::new();
    while let Some(line) = lines.next_line()? {
        match line {
            Line::Whole { at, bytes } => {
                found.whole = at + bytes.len() as u64 + 1;
                last.clear();
                last.extend_from_slice(bytes);
            }
            Line::TooLong { .. } => {
                found.foreign = true;
                return Ok(found);
            }
        }
    }
    if found.whole > 0 {
        let record: Value = serde_json::from_slice(&last).unwrap_or_default();
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let event = &record["event"];
        found.last = (record["type"] == "event")
            .then(|| {
                Some(Last {
                    trajectory: text(&record["trajectory_id"])?,
                    id: text(&event["event_id"])?,
                    time: text(&event["timestamp"])?,
                })
            })
            .flatten();
        found.foreign = found.last.is_none() && record["type"] != "meta";
    }
    Ok(found)
}
