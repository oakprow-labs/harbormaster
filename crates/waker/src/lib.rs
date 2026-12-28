//! Decides when an agent on this machine is to be started, from what a harbormaster server
//! has for it. Nothing here starts a program or talks to a server.

pub mod config;
mod fnv;
pub mod ping;
pub mod rules;
pub mod state;
pub mod state_file;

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
