//! Translates the saved output of an agent program into an ATIF 2 events log.

mod claude;
mod keep_text;
mod subagents;

pub use claude::{Run, Translator};
