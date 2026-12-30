use std::fmt;
use std::io::{self, Read};

use serde_json::{Map, Value};

use crate::record::{Event, Meta, object_of};
use crate::{Line, Lines};

/// The longest line that is read: the least the spec asks of a reader.
pub const MAX_LINE_BYTES: usize = 16 << 20;

#[derive(Debug, PartialEq)]
pub enum Entry {
    Event {
        trajectory_id: Option<String>,
        event: Box<Event>,
    },
    /// A line that is not a record.
    Unreadable {
        at: u64,
    },
    TooLong {
        at: u64,
    },
}

#[derive(Debug)]
#[non_exhaustive]
pub enum ReadError {
    Io(io::Error),
    /// Not an ATIF 2 events log; the text says what was found instead.
    NotAtif(String),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "cannot read the log: {error}"),
            Self::NotAtif(found) => write!(f, "not an ATIF 2 events log: {found}"),
        }
    }
}

impl std::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::NotAtif(_) => None,
        }
    }
}

/// Reads the events of one log. Unknown record types are passed over.
pub struct Reader<R> {
    lines: Lines<R>,
    meta: Option<Meta>,
    refused: Option<String>,
}

impl<R: Read> Reader<R> {
    pub fn new(input: R) -> Self {
        Self {
            lines: Lines::new(input, MAX_LINE_BYTES),
            meta: None,
            refused: None,
        }
    }

    /// The first line of the log, once it has been read and accepted.
    pub fn meta(&self) -> Option<&Meta> {
        self.meta.as_ref()
    }

    /// `None` means that the log has no further whole line yet.
    pub fn next_entry(&mut self) -> Result<Option<Entry>, ReadError> {
        loop {
            if let Some(found) = &self.refused {
                return Err(ReadError::NotAtif(found.clone()));
            }
            let Some(line) = self.lines.next_line().map_err(ReadError::Io)? else {
                return Ok(None);
            };
            let (mut record, bad) = match line {
                Line::Whole { bytes, .. } if bytes.trim_ascii().is_empty() => continue,
                Line::Whole { at, bytes } => (
                    serde_json::from_slice::<Map<String, Value>>(bytes).unwrap_or_default(),
                    Entry::Unreadable { at },
                ),
                Line::TooLong { at } => (Map::new(), Entry::TooLong { at }),
            };
            let kind = record.get("type").and_then(Value::as_str);
            if kind == Some("meta") {
                let meta: Meta = record
                    .remove("meta")
                    .and_then(object_of)
                    .unwrap_or_default();
                match refusal(&meta) {
                    Some(found) => self.refused = Some(found),
                    None => self.meta = Some(meta),
                }
            } else if self.meta.is_none() {
                self.refused = Some("line 1 is not a meta record".to_owned());
            } else if kind == Some("event") {
                let Some(event) = record.remove("event").and_then(object_of) else {
                    return Ok(Some(bad));
                };
                let trajectory_id = match record.remove("trajectory_id") {
                    Some(Value::String(id)) => Some(id),
                    _ => None,
                };
                return Ok(Some(Entry::Event {
                    trajectory_id,
                    event: Box::new(event),
                }));
            } else if kind.is_none() {
                return Ok(Some(bad));
            }
        }
    }
}

fn refusal(meta: &Meta) -> Option<String> {
    let version = meta.schema_version.as_deref().unwrap_or_default();
    let kind = meta.document_type.as_deref().unwrap_or_default();
    let minor = version.strip_prefix("ATIF-v2.").unwrap_or_default();
    let version_2 = !minor.is_empty() && minor.bytes().all(|byte| byte.is_ascii_digit());
    let shown = |text: &str| text.chars().take(40).collect::<String>();
    (!version_2 || kind != "events").then(|| {
        format!(
            "schema_version {:?}, document_type {:?}",
            shown(version),
            shown(kind)
        )
    })
}
