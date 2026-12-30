//! Translates the saved output of an agent program into an ATIF 2 events log.

mod claude;
mod keep_text;

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use harbormaster_atif::{Event, Line, Lines, Writer, create_file, time_from_millis};

pub use claude::{Run, Translator};

/// The longest line of a stream that is read.
const MAX_STREAM_LINE: usize = 8 << 20;

/// Writes the log of one saved Claude Code stream. `log` must not exist yet,
/// and is removed again if the stream cannot be translated whole.
pub fn convert(stream: &Path, log: &Path) -> io::Result<()> {
    // Asked before the file is opened: a named pipe would make that wait.
    if !fs::metadata(stream)?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "the stream is not a plain file",
        ));
    }
    let file = File::open(stream)?;
    let out = create_file(log)?;
    let written = write(file, stream, out);
    if written.is_err() {
        // The first error is the one to report.
        let _ = fs::remove_file(log);
    }
    written
}

fn write(mut file: File, stream: &Path, out: File) -> io::Result<()> {
    let about = file.metadata()?;
    let length = about.len();
    let ended = length == 0 || {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        last == *b"\n"
    };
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
    let mut put =
        |id: &str, events: Vec<Event>| events.iter().try_for_each(|event| writer.event(id, event));
    let id = translator.trajectory_id().to_owned();
    let mut cut = false;
    let mut lines = lines(&mut file, length)?;
    while let Some(line) = lines.next_line()? {
        let events = match line {
            Line::Whole { at, bytes } => {
                // Only the last line can lack its end. If it is no JSON, a
                // part of it is missing.
                if !ended && at + bytes.len() as u64 >= length && !claude::is_object(bytes) {
                    cut = true;
                    continue;
                }
                translator.line(bytes, at, &fallback)
            }
            Line::TooLong { at } => translator.too_long(at, &fallback),
        };
        put(&id, events)?;
    }
    put(&id, translator.finish(None, cut, &fallback))
}

/// The lines of the first `length` bytes, the last one also if it has no end.
fn lines(file: &mut File, length: u64) -> io::Result<Lines<impl Read + '_>> {
    file.rewind()?;
    Ok(Lines::new(
        file.take(length).chain(&b"\n"[..]),
        MAX_STREAM_LINE,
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
