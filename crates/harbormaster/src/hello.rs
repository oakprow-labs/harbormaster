//! The token that a command shows a server before its first request (ADR 0203).

use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::commands::Failure;
use crate::{hint, token_file};

/// As long as `harbormaster-mcp` gives a call.
const ANSWER: Duration = Duration::from_secs(30);
/// The longest answer to the token that is read.
const ANSWER_BYTES: usize = 8 * 1024;

/// The token last read, kept out of what a command says.
static TOKEN: OnceLock<String> = OnceLock::new();

/// The token in the file that `HARBORMASTER_TOKEN_FILE` names, or `None` without the
/// variable.
pub fn token() -> Result<Option<&'static str>, Failure> {
    let Some(file) = std::env::var_os("HARBORMASTER_TOKEN_FILE") else {
        return Ok(None);
    };
    let token = token_file::read(file.as_ref())?;
    Ok(Some(TOKEN.get_or_init(|| token)))
}

/// `text` without the token. A program on the server's port can send back what it was sent,
/// and the commands write a name or a value of its answer between quotes, with escapes.
pub fn hidden(text: &str) -> String {
    let Some(token) = TOKEN.get() else {
        return text.to_owned();
    };
    let word = hint::word(token);
    let debug = format!("{token:?}");
    [between_quotes(&word), between_quotes(&debug), token]
        .iter()
        .fold(text.to_owned(), |text, form| {
            text.replace(form, "[the token]")
        })
}

fn between_quotes(text: &str) -> &str {
    text.strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .unwrap_or(text)
}

/// Shows the server at the other end of `socket` the token. Nothing else has been sent, and
/// nothing of what comes after the answer is read.
pub async fn show(socket: &mut TcpStream, token: &str) -> Result<(), Failure> {
    let addr = socket.peer_addr()?;
    match timeout(ANSWER, answer(socket, token)).await {
        Ok(Ok(reply)) => accepted(addr, &reply),
        Ok(Err(e)) if e.kind() == ErrorKind::UnexpectedEof => {
            Err(token_file::not_shown(addr, "the server closed the connection").into())
        }
        Ok(Err(e)) => Err(token_file::not_shown(addr, &e.to_string()).into()),
        Err(_) => Err(token_file::no_answer(addr, ANSWER).into()),
    }
}

async fn answer(socket: &mut TcpStream, token: &str) -> std::io::Result<Vec<u8>> {
    let hello = format!("{}\n", json!({"op": "authenticate", "token": token}));
    socket.write_all(hello.as_bytes()).await?;
    let mut line = Vec::new();
    while line.len() < ANSWER_BYTES {
        match socket.read_u8().await? {
            b'\n' => break,
            byte => line.push(byte),
        }
    }
    Ok(line)
}

fn accepted(addr: SocketAddr, reply: &[u8]) -> Result<(), Failure> {
    let reply: Value = serde_json::from_slice(reply)
        .map_err(|_| token_file::not_shown(addr, "the answer is not one of harbormaster"))?;
    let error = reply.get("error").and_then(Value::as_str);
    let code = reply.get("code").and_then(Value::as_str);
    Err(match error {
        None if reply.get("ok") == Some(&Value::Bool(true)) => return Ok(()),
        None => token_file::not_shown(addr, "the server did not say ok"),
        Some(_) if code == Some("unauthorized") => token_file::not_accepted(addr),
        Some(e) if e.starts_with("bad request: unknown variant `authenticate`") => {
            token_file::too_old(addr)
        }
        Some(e) => token_file::not_shown(addr, e),
    }
    .into())
}
