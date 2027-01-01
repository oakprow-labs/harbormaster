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
mod shown;
pub mod state;
pub mod state_file;
#[cfg(unix)]
mod streams;
pub mod switch;
mod token;
// The same reading of the file and the same messages as in `harbormaster-mcp`. A `path`
// can leave the directory of a crate that is never published (ADR 0204).
#[path = "../../mcp/src/token_file.rs"]
mod token_file;
#[cfg(unix)]
mod waker;

pub use shown::shown;

/// The longest answer of the server that is read.
const MOST_BYTES: usize = 64 * 1024 * 1024;

/// How long the server has to answer the token.
const TOKEN_ANSWER: std::time::Duration = std::time::Duration::from_secs(20);

/// An error of the server or of the link to it, as it may be said.
fn told(e: &harbormaster_client::Error) -> String {
    if token::needs_token(e) {
        token::NEEDS_TOKEN.into()
    } else {
        token::said(&e.to_string())
    }
}
