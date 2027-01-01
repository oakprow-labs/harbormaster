//! A minimal harbormaster server: one writer queue over a `crewlog` store,
//! served as newline-delimited JSON on a local TCP port.
#![forbid(unsafe_code)]

mod access;
pub mod backup;
mod hint;
pub mod lessons;
pub mod plan;
mod queue;
mod server;
mod spool;

pub use access::Access;
pub use queue::WriterQueue;
pub use server::{MAX_LINE_BYTES, Reserved, Server};
