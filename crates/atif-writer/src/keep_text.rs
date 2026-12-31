//! What of a stream is kept in a log: every text is masked first, then cut to
//! the limit of its kind, and what was changed or left out is marked.

use harbormaster_atif::{left_out, mask_and_cut, names_a_secret};
use serde_json::{Map, Value, json};

/// Bytes kept from the start and from the end of a text.
pub(crate) type Limit = (usize, usize);

pub(crate) const COMMAND: Limit = (3072, 1024);
pub(crate) const OUTPUT: Limit = (1024, 3072);
pub(crate) const SAID: Limit = (1024, 1024);
/// Far over any real path, name or id, which are kept in full.
pub(crate) const WHOLE: Limit = (32 << 10, 32 << 10);
pub(crate) const ARGUMENT: Limit = (100, 100);

pub(crate) const REDACTED: &str = "[REDACTED]";

/// The text that may go into a log, and its mark if it was changed.
pub(crate) fn keep(text: &str, (head, tail): Limit) -> (String, Option<Value>) {
    let kept = mask_and_cut(text, head, tail);
    (kept.text, kept.mark)
}

/// A name, id or other short text of the stream, masked, without a mark.
pub(crate) fn name(text: &str) -> String {
    keep(text, WHOLE).0
}

/// The mark of a value that is not kept: the size of a text, or of the JSON of
/// anything else.
pub(crate) fn omitted(value: &Value) -> Value {
    let bytes = match value {
        Value::String(text) => text.len(),
        other => other.to_string().len(),
    };
    left_out(bytes as u64)
}

/// An argument that is no command, path or content. A short value that needs
/// no mask stays as it is; any other that is not a text becomes its JSON.
pub(crate) fn argument(key: &str, value: &Value) -> (Value, Option<Value>) {
    if names_a_secret(key) && can_be_secret(key, value) {
        return (REDACTED.into(), Some(hidden_by_name(None, 1)));
    }
    let mut safe = value.clone();
    let hidden = hide_named(&mut safe);
    let text = match &safe {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let (kept, mark) = keep(&text, ARGUMENT);
    let value = match mark {
        Some(_) => kept.into(),
        None => safe,
    };
    let mark = match hidden {
        0 => mark,
        count => Some(hidden_by_name(mark, count)),
    };
    (value, mark)
}

/// Masks each value inside this one that is under a name of a secret, and
/// counts them.
fn hide_named(value: &mut Value) -> u64 {
    match value {
        Value::Array(items) => items.iter_mut().map(hide_named).sum(),
        Value::Object(fields) => fields
            .iter_mut()
            .map(|(key, value)| {
                if names_a_secret(key) && can_be_secret(key, value) {
                    *value = REDACTED.into();
                    1
                } else {
                    hide_named(value)
                }
            })
            .sum(),
        _ => 0,
    }
}

/// Adds to a mark that `count` values were masked for their names.
fn hidden_by_name(mark: Option<Value>, count: u64) -> Value {
    let entry =
        json!({"strategy": "masked", "reason": "secret", "code": "named_value", "count": count});
    let mut mark = mark.unwrap_or_else(|| json!({}));
    match mark["redactions"].as_array_mut() {
        Some(entries) => entries.push(entry),
        None => mark["redactions"] = json!([entry]),
    }
    mark
}

/// As in a text: a count such as `max_tokens` stays.
fn can_be_secret(key: &str, value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(_) | Value::Number(_) => key.to_ascii_uppercase().contains("PASSWORD"),
        _ => true,
    }
}

/// Puts a mark under its field, if there is one.
pub(crate) fn mark(marks: &mut Map<String, Value>, field: impl Into<String>, mark: Option<Value>) {
    if let Some(mark) = mark {
        marks.insert(field.into(), mark);
    }
}
