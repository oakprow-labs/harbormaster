//! A view-only web page of a harbormaster server's tasks. The program is in `main.rs`;
//! these are its parts.

pub mod board;
pub mod html;
pub mod http;
pub mod listener;
pub mod page;
mod reads;
pub mod rules;
pub mod site;
// How the waker shows text from outside.
#[path = "../../waker/src/shown.rs"]
mod shown;
// The connection with the machine's token, as the waker and `harbormaster-mcp` have it.
// A `path` can leave the directory of a crate that is never published (ADR 0204).
#[path = "../../waker/src/token.rs"]
mod token;
#[path = "../../mcp/src/token_file.rs"]
mod token_file;

use shown::shown;
