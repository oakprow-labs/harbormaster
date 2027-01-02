//! The file of lessons that a person has approved (ADR 9011).

use std::fs::OpenOptions;
use std::io::{self, Read};
use std::path::Path;

use crewlog::Lesson;
use serde::Deserialize;
use serde_json::json;

use crate::hint::blank;

/// The longest file that is read, in bytes.
pub const MAX_BYTES: u64 = 1 << 20;

/// A lesson as its writer sent it, which is one line of the file. A lesson with any other
/// field is not the one that was approved.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    id: String,
    failure: String,
    repo: String,
    paths: Vec<String>,
    text: String,
    // Otherwise a line without it would count as one with null.
    #[serde(deserialize_with = "Option::deserialize")]
    test: Option<String>,
}

impl Approval {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn repo(&self) -> &str {
        &self.repo
    }

    pub(crate) fn is_of(&self, lesson: &Lesson) -> bool {
        self.id == lesson.id
            && self.failure == lesson.failure
            && self.repo == lesson.repo
            && self.paths == lesson.paths
            && self.text == lesson.text
            && self.test == lesson.test
    }

    /// The line for the file, without its end: JSON in which every character that a terminal
    /// would hide, or that turns the text round, is written as its number.
    pub fn line(&self) -> String {
        let whole = json!({"id": self.id, "failure": self.failure, "repo": self.repo,
            "paths": self.paths, "text": self.text, "test": self.test});
        let mut line = String::new();
        for c in whole.to_string().chars() {
            let hidden = c.is_control() || !c.is_ascii() && c.escape_debug().len() > 1 || blank(c);
            if hidden {
                let units = c.encode_utf16(&mut [0; 2]).to_vec();
                line.extend(units.iter().map(|unit| format!("\\u{unit:04x}")));
            } else {
                line.push(c);
            }
        }
        line
    }
}

/// What is approved in `file`, in its order. A line that is not whole approves nothing.
///
/// Only a regular file of at most [`MAX_BYTES`] is read, since a pipe could keep the reader
/// waiting for ever, and on Unix only one that not everybody may write.
pub fn read(file: &Path) -> io::Result<Vec<Approval>> {
    let mut options = OpenOptions::new();
    options.read(true);
    // Otherwise opening a pipe waits until somebody writes to it.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = options.open(file)?;
    // Of the open file, since another one can take its name at any time.
    let about = file.metadata()?;
    if !about.is_file() {
        return Err(io::Error::other("it is not a file"));
    }
    #[cfg(unix)]
    if std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o002 != 0 {
        return Err(io::Error::other(
            "every user of this machine may change it; run chmod o-w on it",
        ));
    }
    let mut lines = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut lines)?;
    if lines.len() as u64 > MAX_BYTES {
        return Err(io::Error::other(format!("it has over {MAX_BYTES} bytes")));
    }
    let lines = lines.split(|b| *b == b'\n');
    Ok(lines
        // Serde would also take an array of the six values, which names none of them.
        .filter(|line| line.trim_ascii_start().starts_with(b"{"))
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect())
}
