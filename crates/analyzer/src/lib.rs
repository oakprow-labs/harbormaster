//! Flags agent runs that fail in a loop, from their ATIF 2 events logs.
//! No text from a log decides anything.

mod rules;
mod seen;
mod shown;

pub use rules::{Flag, Kind, Rules, Summary};
pub use shown::shown;
