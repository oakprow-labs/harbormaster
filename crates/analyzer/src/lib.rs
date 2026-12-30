//! Flags agent runs that fail in a loop, from their ATIF 2 events logs.
//! No text from a log decides anything.

#[cfg(unix)]
mod flags_file;
#[cfg(unix)]
mod follow;
mod rules;
mod seen;
mod shown;

#[cfg(unix)]
pub use follow::{Follow, Looked};
pub use rules::{Flag, Kind, Rules, Summary};
pub use shown::shown;
