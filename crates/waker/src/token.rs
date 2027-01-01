//! Connecting to a server, with the machine's token first if `HARBORMASTER_TOKEN_FILE`
//! names its file. The dashboard takes this file too (ADR 0204).

use std::env;
use std::net::SocketAddr;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use harbormaster_client::{Client, Error};
use tokio::time::timeout;

use crate::token_file;

pub(crate) const VARIABLE: &str = "HARBORMASTER_TOKEN_FILE";

/// What to say when a server with a list of tokens refuses a request that came with none.
pub(crate) const NEEDS_TOKEN: &str = "the server needs a token: set HARBORMASTER_TOKEN_FILE to \
    the file that holds this machine's token. Nothing was changed";

/// The token last sent, kept out of what is said.
static SENT: Mutex<Option<String>> = Mutex::new(None);

/// The token as the file has it now, or `None` without the variable. Read it before
/// connecting, so that a bad file opens no connection.
pub(crate) fn read() -> Result<Option<String>, String> {
    env::var_os(VARIABLE)
        .map(|file| token_file::read(file.as_ref()))
        .transpose()
}

/// Shows the server the token, which has to be the first thing on the connection.
pub(crate) async fn show(
    client: &mut Client,
    server: SocketAddr,
    token: &str,
    limit: Duration,
) -> Result<(), String> {
    *SENT.lock().unwrap_or_else(PoisonError::into_inner) = Some(token.to_owned());
    match timeout(limit, client.authenticate(token)).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(refused(server, &e)),
        Err(_) => Err(token_file::no_answer(server, limit)),
    }
}

fn refused(server: SocketAddr, e: &Error) -> String {
    match e {
        Error::Server(said) if said.starts_with("bad request: unknown variant `authenticate`") => {
            token_file::too_old(server)
        }
        Error::Refused { code, .. } if code == "unauthorized" => token_file::not_accepted(server),
        e => token_file::not_shown(server, &hidden(&e.to_string())),
    }
}

/// Whether the server refused a request for want of a token.
pub(crate) fn needs_token(e: &Error) -> bool {
    matches!(e, Error::Refused { code, .. } if code == "unauthorized")
}

/// `text` without the token. A program on the server's port can send back what it was sent,
/// also between quotes, with escapes.
pub(crate) fn hidden(text: &str) -> String {
    match &*SENT.lock().unwrap_or_else(PoisonError::into_inner) {
        Some(token) => {
            let quoted = format!("{token:?}");
            let escaped = &quoted[1..quoted.len() - 1];
            text.replace(escaped, "[the token]")
                .replace(token.as_str(), "[the token]")
        }
        None => text.to_owned(),
    }
}
