use std::io::{self, ErrorKind, Write};

use serde_json::{Value, json};

use crate::read::{too_deep, too_many_values};
use crate::{Event, MAX_LINE_BYTES};

/// Writes an events log: the `meta` line first, then one event on each line.
pub struct Writer<W> {
    out: W,
}

impl<W: Write> Writer<W> {
    /// Writes the `meta` line. `create_time` is the moment of writing.
    pub fn new(out: W, create_time: &str) -> io::Result<Self> {
        let mut writer = Self { out };
        writer.line(json!({"type": "meta", "meta": {
            "schema_version": "ATIF-v2.0",
            "document_type": "events",
            "create_time": create_time,
        }}))?;
        Ok(writer)
    }

    /// What is written to, so that the lines in a buffer can be taken out.
    pub fn get_mut(&mut self) -> &mut W {
        &mut self.out
    }

    /// Refuses an event without a trajectory, an id or a time, and one whose
    /// line the reader would skip. Nothing is written then. The form of the
    /// time, and that an action has an id, are for the caller to see to.
    ///
    /// Arguments and extensions that the caller built thousands of levels deep
    /// can overflow the stack before they are refused.
    pub fn event(&mut self, trajectory_id: &str, event: &Event) -> io::Result<()> {
        let known = |text: &Option<String>| text.as_deref().is_some_and(|text| !text.is_empty());
        if trajectory_id.is_empty() || !known(&event.event_id) || !known(&event.timestamp) {
            return Err(refused("an event needs a trajectory, an id and a time"));
        }
        self.line(json!({"type": "event", "trajectory_id": trajectory_id, "event": event}))
    }

    fn line(&mut self, mut record: Value) -> io::Result<()> {
        drop_nulls(&mut record);
        let mut line = serde_json::to_vec(&record)?;
        if line.len() > MAX_LINE_BYTES || too_many_values(&line) {
            return Err(refused("the line is too long to be read"));
        }
        if too_deep(&line) {
            return Err(refused("the line is nested too deep to be read"));
        }
        line.push(b'\n');
        self.out.write_all(&line)
    }
}

fn refused(why: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, why)
}

/// Arguments and extensions are free JSON, so they can hold `null`.
fn drop_nulls(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|_, field| !field.is_null());
            fields.values_mut().for_each(drop_nulls);
        }
        Value::Array(items) => {
            items.retain(|item| !item.is_null());
            items.iter_mut().for_each(drop_nulls);
        }
        _ => {}
    }
}
