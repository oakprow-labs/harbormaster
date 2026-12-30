//! `flags.jsonl`: a line with the format number, one line for each flag, and
//! `{"done":true}` once the run has ended. Every addition first looks at what
//! is there, so that a stop at any moment leaves each record once.

use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;

use harbormaster_atif::{create_file, open_plain};
use serde::Deserialize;
use serde_json::Value;

use crate::{Flag, Kind};

const FORMAT: u64 = 1;
/// Far over what one line of each kind of flag takes.
const MAX_BYTES: u64 = 64 << 10;

/// What a file holds.
#[derive(Default)]
pub(crate) struct There {
    pub flags: Vec<Kind>,
    pub done: bool,
    /// Its last line has no end.
    pub unfinished: bool,
    /// The bytes of its whole lines.
    whole: u64,
}

pub(crate) enum Refused {
    /// It may work on a later try.
    Io,
    /// Not a flags file of this format; it is left as it is.
    Foreign,
}

impl From<io::Error> for Refused {
    fn from(_: io::Error) -> Self {
        Self::Io
    }
}

/// What is at `path`; nothing if there is no file.
pub(crate) fn read(path: &Path) -> Result<There, Refused> {
    let file = match open_plain(path, OpenOptions::new().read(true)) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(There::default()),
        file => file?,
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Refused::Foreign);
    }
    let end = bytes.iter().rposition(|&byte| byte == b'\n');
    let whole = end.map_or(0, |end| end + 1);
    let mut there = There {
        whole: whole as u64,
        unfinished: whole < bytes.len(),
        ..There::default()
    };
    let lines = bytes[..whole].split(|&byte| byte == b'\n');
    for (number, line) in lines.filter(|line| !line.is_empty()).enumerate() {
        let record: Value = serde_json::from_slice(line).unwrap_or_default();
        if number == 0 {
            if record["format"] != FORMAT {
                return Err(Refused::Foreign);
            }
        } else if record["done"] == true {
            there.done = true;
        } else {
            there.flags.extend(Kind::deserialize(&record["flag"]).ok());
        }
    }
    Ok(there)
}

/// Adds the flags of a kind that is not there yet, and the end if `done`. An
/// unfinished last line is cut off first.
pub(crate) fn add(path: &Path, flags: &[Flag], done: bool) -> Result<(), Refused> {
    let mut there = read(path)?;
    let mut text = Vec::new();
    if there.whole == 0 {
        text.extend_from_slice(format!("{{\"format\":{FORMAT}}}\n").as_bytes());
    }
    for flag in flags {
        if !there.flags.contains(&flag.flag) {
            there.flags.push(flag.flag);
            serde_json::to_writer(&mut text, flag).map_err(io::Error::from)?;
            text.push(b'\n');
        }
    }
    if done && !there.done {
        text.extend_from_slice(b"{\"done\":true}\n");
    }
    let mut file = match open_plain(path, OpenOptions::new().append(true)) {
        Err(error) if error.kind() == ErrorKind::NotFound => create_file(path)?,
        file => file?,
    };
    if file.metadata()?.len() > there.whole {
        file.set_len(there.whole)?;
    }
    Ok(file.write_all(&text)?)
}
