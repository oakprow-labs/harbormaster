//! Decides when an agent on this machine is to be started, from what a harbormaster server
//! has for it, and starts it. [`rules`] decides, [`run`] does the rest. [`switch`] and
//! `commands` are for a person.

#[cfg(unix)]
mod agent;
#[cfg(unix)]
mod board;
#[cfg(unix)]
pub mod commands;
pub mod config;
mod fnv;
pub mod pace;
pub mod ping;
pub mod rules;
pub mod run;
pub mod state;
pub mod state_file;
#[cfg(unix)]
mod streams;
pub mod switch;
#[cfg(unix)]
mod waker;
#[cfg(unix)]
mod whole;

/// Text from the board or the config as a log line may show it: in quotes, with everything
/// that does not show written as an escape, and at most 100 characters of it.
pub fn shown(text: &str) -> String {
    const MOST: usize = 100;
    let start: String = text.chars().take(MOST).collect();
    if start.len() == text.len() {
        format!("{start:?}")
    } else {
        format!("{start:?}... ({} bytes)", text.len())
    }
}
