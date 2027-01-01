use std::fmt;
use std::io::{self, Read};

use serde_json::{Map, Value};

use crate::record::{Event, Meta, object_of};
use crate::{Line, Lines};

/// The longest line that is read: the least the spec asks of a reader.
pub const MAX_LINE_BYTES: usize = 16 << 20;

/// The most JSON values that are read from one line, so that a line of many
/// small values cannot take far more memory than its own size.
pub const MAX_LINE_VALUES: usize = 100_000;
/// How many `multi` inside each other are read in an action's canonical form.
/// Each level makes reading a line cost one more copy of what is inside it.
pub const MAX_MULTI_DEPTH: usize = 4;
/// The nesting at which `serde_json` gives up.
const PARSER_DEPTH: u32 = 128;

#[derive(Debug, PartialEq)]
pub enum Entry {
    Event {
        trajectory_id: Option<String>,
        event: Box<Event>,
    },
    /// A line that is not a record.
    Unreadable { at: u64 },
    /// A line with more bytes or values than are read.
    TooLong { at: u64 },
    /// Follows an event of which a `multi` nested deeper than
    /// [`MAX_MULTI_DEPTH`] was left out.
    TooDeep { at: u64 },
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
    /// What is given before the next line is read.
    queued: Option<Entry>,
}

impl<R: Read> Reader<R> {
    pub fn new(input: R) -> Self {
        Self {
            lines: Lines::new(input, MAX_LINE_BYTES),
            meta: None,
            refused: None,
            queued: None,
        }
    }

    /// What is read from, so that more can be put into it. Once
    /// [`Reader::next_entry`] has given `None`, nothing of it is held back.
    pub fn get_mut(&mut self) -> &mut R {
        self.lines.get_mut()
    }

    /// The first line of the log, once it has been read and accepted.
    pub fn meta(&self) -> Option<&Meta> {
        self.meta.as_ref()
    }

    /// `None` means that the log has no further whole line yet.
    pub fn next_entry(&mut self) -> Result<Option<Entry>, ReadError> {
        if let Some(entry) = self.queued.take() {
            return Ok(Some(entry));
        }
        loop {
            if let Some(found) = &self.refused {
                return Err(ReadError::NotAtif(found.clone()));
            }
            let Some(line) = self.lines.next_line().map_err(ReadError::Io)? else {
                return Ok(None);
            };
            let (Line::Whole { at, .. } | Line::TooLong { at }) = line;
            let (mut record, bad) = match line {
                Line::Whole { bytes, .. } if bytes.trim_ascii().is_empty() => continue,
                Line::Whole { at, bytes } if too_many_values(bytes) => {
                    (Map::new(), Entry::TooLong { at })
                }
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
                let mut event = record.remove("event");
                let too_deep = event.as_mut().is_some_and(cap_multi);
                let Some(event) = event.and_then(object_of) else {
                    return Ok(Some(bad));
                };
                let trajectory_id = match record.remove("trajectory_id") {
                    Some(Value::String(id)) => Some(id),
                    _ => None,
                };
                self.queued = too_deep.then_some(Entry::TooDeep { at });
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

/// Leaves out what is nested deeper than [`MAX_MULTI_DEPTH`], before the
/// record is built; says whether there was any.
fn cap_multi(event: &mut Value) -> bool {
    let mut left_out = false;
    if let Some(canonical) = event.pointer_mut("/action/canonical") {
        left_out |= cap(canonical, MAX_MULTI_DEPTH);
    }
    let actions = event
        .pointer_mut("/step/actions")
        .and_then(Value::as_array_mut);
    for action in actions.into_iter().flatten() {
        if let Some(canonical) = action.get_mut("canonical") {
            left_out |= cap(canonical, MAX_MULTI_DEPTH);
        }
    }
    left_out
}

fn cap(canonical: &mut Value, levels: usize) -> bool {
    let Value::Object(fields) = canonical else {
        return false;
    };
    let Some(levels) = levels.checked_sub(1) else {
        return fields.remove("multi").is_some();
    };
    let actions = fields
        .get_mut("multi")
        .and_then(|multi| multi.get_mut("actions"))
        .and_then(Value::as_array_mut);
    let mut left_out = false;
    for action in actions.into_iter().flatten() {
        left_out |= cap(action, levels);
    }
    left_out
}

pub(crate) fn too_many_values(line: &[u8]) -> bool {
    has_more_values(line, MAX_LINE_VALUES)
}

/// Whether a line of JSON holds more than `limit` values, counted without
/// parsing it, so that a caller can refuse it before it takes the memory. An
/// empty list or object counts as two.
pub fn has_more_values(line: &[u8], limit: usize) -> bool {
    values_and_depth(line, limit).0 > limit
}

/// Whether the parser would give up on the nesting of this line.
pub(crate) fn too_deep(line: &[u8]) -> bool {
    values_and_depth(line, MAX_LINE_VALUES).1 >= PARSER_DEPTH
}

/// Counts what can start a value in JSON, outside strings, and the line itself,
/// and the deepest nesting. The parser refuses deep nesting by itself, so the
/// count ends there.
fn values_and_depth(line: &[u8], limit: usize) -> (usize, u32) {
    let (mut values, mut depth, mut text, mut escaped) = (1, 0_u32, false, false);
    let mut deepest = 0;
    for &byte in line {
        if escaped {
            escaped = false;
        } else if text {
            escaped = byte == b'\\';
            text = byte != b'"';
        } else {
            match byte {
                b'"' => text = true,
                b'{' | b'[' => (values, depth) = (values + 1, depth + 1),
                b'}' | b']' => depth = depth.saturating_sub(1),
                b',' => values += 1,
                _ => {}
            }
            deepest = deepest.max(depth);
            if values > limit || depth > PARSER_DEPTH {
                break;
            }
        }
    }
    (values, deepest)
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
