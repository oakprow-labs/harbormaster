//! Approval of lessons by a file on the server host (ADR 0194).
//!
//! A lesson is live only while a line in the file named by `HARBORMASTER_LESSONS` holds
//! its id and a hash of its text. The command `harbormaster approve-lesson` prints a line
//! to add; removing a line retires the lesson.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crewlog::Lesson;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The environment variable naming the approval file on the server host.
pub const LESSONS_ENV: &str = "HARBORMASTER_LESSONS";

/// The file named by [`LESSONS_ENV`], if it is set.
pub fn path_from_env() -> Option<PathBuf> {
    std::env::var_os(LESSONS_ENV).map(PathBuf::from)
}

/// The lowercase SHA-256 of a lesson's text, in hexadecimal.
pub fn hash_text(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// The line to add to the approval file for `id` with `hash`. An id with white space or
/// other line-breaking characters, or one that would start a comment or a JSON line, is
/// written as one JSON object so it stays on one line and reads back as itself.
pub fn approval_line(id: &str, hash: &str) -> String {
    if id.is_empty()
        || id.starts_with('#')
        || id.starts_with('{')
        || id.contains(char::is_whitespace)
    {
        return serde_json::json!({"id": id, "hash": hash}).to_string();
    }
    format!("{id} {hash}")
}

/// Reads the approved `(id, hash)` pairs from `file`. A missing or unreadable file
/// approves nothing. Malformed lines are ignored, as a damaged file must never make a
/// lesson live by accident.
pub fn approvals_in(file: &Path) -> HashSet<(String, String)> {
    let Ok(contents) = std::fs::read_to_string(file) else {
        return HashSet::new();
    };
    parse_approvals(&contents)
}

fn parse_approvals(contents: &str) -> HashSet<(String, String)> {
    let mut approvals = HashSet::new();
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('{') {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let (Some(id), Some(hash)) = (
                value.get("id").and_then(Value::as_str),
                value.get("hash").and_then(Value::as_str),
            ) else {
                continue;
            };
            approvals.insert((id.to_owned(), hash.to_owned()));
            continue;
        }
        let mut fields = line.split_whitespace();
        if let (Some(id), Some(hash), None) = (fields.next(), fields.next(), fields.next()) {
            approvals.insert((id.to_owned(), hash.to_owned()));
        }
    }
    approvals
}

/// Whether `lesson` is live according to the approved pairs: its id and the hash of its
/// current text are both in the file.
pub fn is_live(lesson: &Lesson, approvals: &HashSet<(String, String)>) -> bool {
    approvals.contains(&(lesson.id.clone(), hash_text(&lesson.text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_known_sha256_values() {
        assert_eq!(
            hash_text("check it"),
            "fbd159b6b66184bf011eab37fd92eb76499a55c0f59a70b19835a3eae433d02c"
        );
        assert_eq!(
            hash_text(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn reads_simple_and_json_lines_and_ignores_damage() {
        let approvals = parse_approvals(
            "# a comment\n\
             l1 abc\n\
             {\"id\":\"l 2\",\"hash\":\"def\"}\n\
             broken\n\
             too many fields here\n",
        );
        assert!(approvals.contains(&("l1".into(), "abc".into())));
        assert!(approvals.contains(&("l 2".into(), "def".into())));
        assert_eq!(approvals.len(), 2);
    }

    #[test]
    fn approval_line_stays_on_one_line() {
        assert_eq!(approval_line("l1", "abc"), "l1 abc");
        assert_eq!(approval_line("l 1", "abc"), r#"{"hash":"abc","id":"l 1"}"#);
    }

    #[test]
    fn approval_line_reads_back_for_every_allowed_id_shape() {
        let hash = hash_text("check it");
        for id in ["#l1", "{l1", "l1\nl2", "l1\tl2", " l1 "] {
            let line = approval_line(id, &hash);
            assert!(!line.contains('\n'), "{id:?}: {line}");
            assert!(
                parse_approvals(&line).contains(&(id.into(), hash.clone())),
                "{id:?}: {line}"
            );
        }
    }
}
