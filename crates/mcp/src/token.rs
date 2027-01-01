//! Sending the machine's token on a new connection.

use std::net::SocketAddr;

use harbormaster_client::{Client, Error};
use tokio::time::{Instant, timeout_at};

use crate::{CALL_LIMIT, is_too_old, token_file};

/// Shows the server at `addr` the token, by `deadline`. The tool's own request is not sent
/// before this has worked, so a failure has changed nothing.
pub(crate) async fn send(
    client: &mut Client,
    addr: SocketAddr,
    token: &str,
    deadline: Instant,
) -> Result<(), String> {
    Err(
        match timeout_at(deadline, client.authenticate(token)).await {
            Ok(Ok(_)) => return Ok(()),
            Ok(Err(e)) if is_too_old(&e, "authenticate") => token_file::too_old(addr),
            Ok(Err(Error::Refused { code, .. })) if code == "unauthorized" => {
                token_file::not_accepted(addr)
            }
            Ok(Err(e)) => token_file::not_shown(addr, &e.to_string()),
            Err(_) => token_file::no_answer(addr, CALL_LIMIT),
        },
    )
}
