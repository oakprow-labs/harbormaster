//! The commands `harbormaster set-repo-limit` and `harbormaster list-repos` (ADR 0066).

use std::io::{self, ErrorKind, Write};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::commands::{Failure, SILENCE, broke, reach, say, silent, warn};

/// How many repos the hint about a new name shows.
const SHOWN_REPOS: usize = 20;

#[derive(Deserialize)]
struct Repo {
    repo: String,
    limit: Option<i64>,
    claimed: i64,
}

/// Reads `<number|none>`, where `none` is no limit.
pub fn limit(text: &str) -> Result<Option<i64>, String> {
    if text == "none" {
        return Ok(None);
    }
    match text.parse() {
        Ok(limit) if limit >= 0 => Ok(Some(limit)),
        _ => Err(format!(
            "a limit is `none` or a number from 0 to {}, not {text:?}",
            i64::MAX
        )),
    }
}

/// Sets the limit of `repo`, or takes it away with `None`.
pub async fn set_limit(addr: &str, repo: &str, limit: Option<i64>) -> Result<(), Failure> {
    let mut server = Server::reach(addr).await?;
    let there = server.repos().await?;
    let request = json!({"op": "set_repo_limit", "repo": repo, "limit": limit});
    let unsure = |e| format!("{e}; the limit may be set all the same; list-repos shows it");
    let reply = server.ask(&request).await.map_err(unsure)?;
    let reply = accepted(reply)?;
    if reply.get("ok") != Some(&Value::Bool(true)) {
        return Err(unsure("the server did not say ok".into()).into());
    }
    let name = word(repo);
    say(&match limit {
        None => format!("{name} has no limit"),
        Some(0) => format!("{name} is paused: its limit is 0"),
        Some(limit) => format!("{name} has a limit of {limit}"),
    });
    if let Some(hint) = hint(repo, &there) {
        warn(&hint);
    }
    Ok(())
}

/// Writes one line for each repo that has a limit or an unfinished task. A script can take
/// it apart at the spaces.
pub async fn list(addr: &str) -> Result<(), Failure> {
    let repos = Server::reach(addr).await?.repos().await?;
    if repos.is_empty() {
        warn("no repo has a limit or an unfinished task");
    }
    let lines: String = repos.iter().map(line).collect();
    let mut out = io::stdout();
    match out.write_all(lines.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => {
            Err(format!("cannot write the list: {e}").into())
        }
        _ => Ok(()),
    }
}

fn line(r: &Repo) -> String {
    let limit = r.limit.map_or("none".into(), |limit| limit.to_string());
    format!("{} limit {limit} claimed {}\n", word(&r.repo), r.claimed)
}

/// `name` as one word on one line. It is quoted if it is empty or has a space, a quote, a
/// backslash, a combining accent or a character that nobody would see. A backup that was
/// changed by hand can bring any name.
fn word(name: &str) -> String {
    let quoted = format!("{name:?}").replace(' ', "\\u{20}");
    if name.is_empty() || quoted.len() != name.len() + 2 {
        quoted
    } else {
        name.to_owned()
    }
}

/// What to say about a `repo` that is not among those that are `there`. A limit under a
/// misspelled name counts for no task, and `none` leaves the real one as it was.
fn hint(repo: &str, there: &[Repo]) -> Option<String> {
    if there.is_empty() || there.iter().any(|r| r.repo == repo) {
        return None;
    }
    let shown = there.iter().take(SHOWN_REPOS).map(|r| word(&r.repo));
    let mut others = shown.collect::<Vec<_>>().join(", ");
    if there.len() > SHOWN_REPOS {
        others += &format!(" and {} more", there.len() - SHOWN_REPOS);
    }
    Some(format!(
        "is {} spelled right? It had no limit and has no unfinished task. The repos that have \
         either: {others}",
        word(repo)
    ))
}

/// A connection to the running server.
struct Server<'a> {
    addr: &'a str,
    socket: BufReader<TcpStream>,
}

impl<'a> Server<'a> {
    async fn reach(addr: &'a str) -> Result<Self, Failure> {
        let socket = BufReader::new(reach(addr).await?);
        Ok(Self { addr, socket })
    }

    async fn repos(&mut self) -> Result<Vec<Repo>, Failure> {
        let reply = self.ask(&json!({"op": "list_repos"})).await?;
        let mut reply = accepted(reply)?;
        let repos = reply.get_mut("repos").map(Value::take);
        repos
            .and_then(|repos| serde_json::from_value(repos).ok())
            .ok_or_else(|| self.is_another())
    }

    /// Sends a request and gives the reply, which can be an error from the server.
    async fn ask(&mut self, request: &Value) -> Result<Value, Failure> {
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

    fn is_another(&self) -> Failure {
        format!("{} is not a harbormaster server", self.addr).into()
    }
}

/// The reply, unless it is an error from the server.
fn accepted(reply: Value) -> Result<Value, Failure> {
    match reply.get("error").and_then(Value::as_str) {
        Some(e) if e.starts_with("bad request: unknown variant") => {
            Err("the server is too old for this; upgrade it".into())
        }
        Some(e) => Err(format!("the server refused: {e}").into()),
        None => Ok(reply),
    }
}
