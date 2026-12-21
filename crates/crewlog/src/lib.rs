//! Storage layer for harbormaster.

/// Rewrites `?` markers into numbered `$n` markers, skipping string
/// literals and quoted identifiers.
pub fn numbered_placeholders(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 8);
    let mut quote: Option<char> = None;
    let mut count = 0usize;
    for c in sql.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => {
                quote = None;
                out.push(c);
            }
            (None, '\'' | '"') => {
                quote = Some(c);
                out.push(c);
            }
            (None, '?') => {
                count += 1;
                out.push('$');
                out.push_str(&count.to_string());
            }
            _ => out.push(c),
        }
    }
    out
}

mod db;
mod pg_store;
mod store;
mod turso_store;

pub use db::{Db, connect};
pub use pg_store::PgStore;
pub use store::{Error, Note, Store, Task};
pub use turso_store::{CheckpointTask, TursoStore};

/// Wraps `keyword` as a `LIKE` pattern that matches it literally anywhere.
pub(crate) fn contains_pattern(keyword: &str) -> String {
    let mut out = String::with_capacity(keyword.len() + 2);
    out.push('%');
    for c in keyword.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

pub(crate) fn check_outcome(outcome: &str) -> Result<(), Error> {
    match outcome {
        "done" | "failed" => Ok(()),
        other => Err(Error::Config(format!(
            "a task outcome is `done` or `failed`, not `{other}`"
        ))),
    }
}
