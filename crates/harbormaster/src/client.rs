//! What the commands that send requests to a running server share.

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::commands::{Failure, SILENCE, broke, reach, silent};
use crate::shown::address;

/// A connection to the running server.
pub struct Server<'a> {
    addr: &'a str,
    socket: BufReader<TcpStream>,
}

impl<'a> Server<'a> {
    pub async fn reach(addr: &'a str) -> Result<Self, Failure> {
        let socket = BufReader::new(reach(addr).await?);
        Ok(Self { addr, socket })
    }

    /// Sends a request and gives the reply, which can be an error from the server.
    pub async fn ask(&mut self, request: &Value) -> Result<Value, Failure> {
        let request = format!("{request}\n");
        self.socket
            .write_all(request.as_bytes())
            .await
            .map_err(|e| broke(&e))?;
        let mut reply = Vec::new();
        timeout(SILENCE, self.socket.read_until(b'\n', &mut reply))
            .await
            .map_err(|_| silent())?
            .map_err(|e| broke(&e))?;
        if !reply.ends_with(b"\n") {
            return Err("the server closed the connection without an answer".into());
        }
        serde_json::from_slice(&reply).map_err(|_| self.is_another())
    }

    pub fn is_another(&self) -> Failure {
        format!("{} is not a harbormaster server", address(self.addr)).into()
    }
}

/// The reply, unless it is an error from the server.
pub fn accepted(reply: Value) -> Result<Value, Failure> {
    match reply.get("error").and_then(Value::as_str) {
        Some(e) if e.starts_with("bad request: unknown variant") => {
            Err("the server is too old for this; upgrade it".into())
        }
        Some(e) => Err(format!("the server refused: {e}").into()),
        None => Ok(reply),
    }
}
