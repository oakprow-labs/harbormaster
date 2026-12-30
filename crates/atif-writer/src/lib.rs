//! Translates the saved output of an agent program into an ATIF 2 events log,
//! and looks after the folder of such logs.

mod claude;
#[cfg(unix)]
mod clean;
#[cfg(unix)]
mod follow;
mod keep_text;
#[cfg(unix)]
mod log_folder;
mod subagents;
#[cfg(unix)]
mod watch;

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use harbormaster_atif::{Event, Line, Lines, Writer, create_file, time_from_millis};

pub use claude::{Run, Translator};
#[cfg(unix)]
pub use clean::{MAX_LOG_AGE, MAX_LOG_BYTES, clean};
#[cfg(unix)]
pub use follow::{Disk, Follower, Look, OsDisk, remove_run};
#[cfg(unix)]
pub use log_folder::run_folder;
#[cfg(unix)]
pub use watch::Watch;

/// Writes the log of one saved Claude Code stream. `log` must not exist yet,
/// and is removed again if the stream cannot be translated whole, unless the
/// program is killed. An error in opening one of the two begins with `STREAM: `
/// or `LOG: `.
pub fn convert(stream: &Path, log: &Path) -> io::Result<()> {
    // Asked before the file is opened: a named pipe would make that wait.
    if !fs::metadata(stream).map_err(of("STREAM"))?.is_file() {
        let error = io::Error::new(ErrorKind::InvalidInput, "the stream is not a plain file");
        return Err(of("STREAM")(error));
    }
    let file = File::open(stream).map_err(of("STREAM"))?;
    let out = create_file(log).map_err(of("LOG"))?;
    let written = write(file, stream, out);
    if written.is_err() {
        // The first error is the one to report.
        let _ = fs::remove_file(log);
    }
    written
}

/// Says which of the two paths an error is about.
fn of(path: &'static str) -> impl Fn(io::Error) -> io::Error {
    move |error| io::Error::new(error.kind(), format!("{path}: {error}"))
}

fn write(mut file: File, stream: &Path, out: File) -> io::Result<()> {
    let about = file.metadata()?;
    let length = about.len();
    // Lines before the first time of the stream's own are given that time,
    // for no time in a log may be earlier than the one before it.
    let fallback = match first_time(&mut file, length)? {
        Some(time) => time,
        None => text_time(about.modified()?),
    };
    let id = stream.file_stem().unwrap_or_default().to_string_lossy();
    let mut translator = Translator::new(Run {
        id: id.into_owned(),
        session: String::new(),
        task: None,
    });
    let mut writer = Writer::new(out, &text_time(SystemTime::now()))?;
    let mut put = |events: Vec<(String, Event)>| {
        events
            .iter()
            .try_for_each(|(trajectory, event)| writer.event(trajectory, event))
    };
    let mut cut = false;
    let mut lines = lines(&mut file, length)?;
    while let Some(line) = lines.next_line()? {
        let events = match line {
            Line::Whole { at, bytes } => {
                // Only a last line without its end reaches the length.
                if at + bytes.len() as u64 >= length && claude::is_part(bytes) {
                    cut = true;
                    continue;
                }
                translator.line(bytes, at, &fallback)
            }
            Line::TooLong { at } => translator.too_long(at, &fallback),
        };
        put(events)?;
    }
    put(translator.finish(None, cut, &fallback))
}

/// The lines of the first `length` bytes, the last one also if it has no end.
fn lines(file: &mut File, length: u64) -> io::Result<Lines<impl Read + '_>> {
    file.rewind()?;
    Ok(Lines::new(
        file.take(length).chain(&b"\n"[..]),
        claude::MAX_LINE,
    ))
}

fn first_time(file: &mut File, length: u64) -> io::Result<Option<String>> {
    let mut lines = lines(file, length)?;
    while let Some(line) = lines.next_line()? {
        if let Line::Whole { bytes, .. } = line
            && let Some(time) = claude::own_time(bytes)
        {
            return Ok(Some(time));
        }
    }
    Ok(None)
}

/// A time before 1970 reads as 1970, and one after 9999 as its last moment.
fn text_time(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since.as_millis())
        .ok()
        .and_then(time_from_millis)
        .unwrap_or_else(|| "9999-12-31T23:59:59.999Z".to_owned())
}
