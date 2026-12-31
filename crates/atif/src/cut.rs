use serde_json::{Value, json};

use crate::NAMESPACE;
use crate::mask::mask;

/// A text that may go into a log, and its entry for `modified_fields`.
#[derive(Debug)]
pub struct Kept {
    pub text: String,
    /// `None` if nothing was masked or cut.
    pub mark: Option<Value>,
}

/// Masks the secrets it knows, then keeps at most `head` bytes from the start
/// and `tail` bytes from the end, in whole characters. It cannot find every
/// secret.
pub fn mask_and_cut(text: &str, head: usize, tail: usize) -> Kept {
    let (mut text, found) = mask(text);
    let mut mark = json!({});
    if !found.is_empty() {
        mark["redactions"] = found
            .into_iter()
            .map(|(code, count)| {
                json!({"strategy": "masked", "reason": "secret", "code": code, "count": count})
            })
            .collect();
    }
    if text.len() > head.saturating_add(tail) {
        mark["truncation"] = json!({"strategy": "head_tail", "original_bytes": text.len()});
        let mut start = head;
        while !text.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = text.len() - tail;
        while !text.is_char_boundary(end) {
            end += 1;
        }
        text.replace_range(start..end, "");
    }
    let marked = mark != json!({});
    Kept {
        text,
        mark: marked.then_some(mark),
    }
}

/// The entry for a text of `bytes` bytes that is not kept at all. The field it
/// belongs to holds an empty string or is left out.
pub fn left_out(bytes: u64) -> Value {
    json!({
        "redactions": [{"strategy": "omitted", "reason": "policy"}],
        "extensions": {NAMESPACE: {"bytes": bytes}},
    })
}
