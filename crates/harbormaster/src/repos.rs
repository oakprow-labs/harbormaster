//! The commands `harbormaster set-repo-limit` and `harbormaster list-repos` (ADR 0066).

use std::io::{self, ErrorKind, Write};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::commands::{Failure, SILENCE, broke, may_hold_password, reach, say, silent, warn};
use crate::hint::{self, word};
use crate::shown::address;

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
        _ => {
            // A limit has none of these, and a URL or a part of one does.
            let url = text.contains([':', '@', '/', '?', '=']) || text.contains("%40");
            let given = match url {
                true => "what looks like a database URL".into(),
                false => format!("{text:?}"),
            };
            let max = i64::MAX;
            Err(format!(
                "a limit is `none` or a number from 0 to {max}, not {given}"
            ))
        }
    }
}

/// Sets the limit of `repo`, or takes it away with `None`.
pub async fn set_limit(addr: &str, repo: &str, limit: Option<i64>) -> Result<(), Failure> {
    let mut server = Server::reach(addr).await?;
    let there = server.repos().await?;
    // A new limit under such a name would be stored and listed, and no task has that name.
    if limit.is_some() && may_hold_password(repo) && !there.iter().any(|r| r.repo == repo) {
        return Err(
            "the repo given looks like a part of a database URL; give the name that its \
             tasks have, such as web or org/web"
                .into(),
        );
    }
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
    // A limit under a misspelled name counts for no task, and `none` leaves the real one.
    let there: Vec<_> = there.iter().map(|r| r.repo.as_str()).collect();
    if let Some(hint) = hint::about(repo, "had no limit and has no unfinished task", &there) {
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
        format!("{} is not a harbormaster server", address(self.addr)).into()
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

#[cfg(test)]
mod tests {
    use super::*;

    /// `list-repos` and `set-repo-limit` both begin with this question.
    #[tokio::test]
    async fn a_question_about_the_repos_is_given_up_after_60_seconds_of_silence() {
        // Connects, and then says nothing: nobody accepts it.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let mut server = Server::reach(&addr).await.unwrap();
        // From here the clock jumps to the next timer whenever nothing else is left to do.
        tokio::time::pause();
        let asked = tokio::time::Instant::now();

        let gave_up = timeout(2 * SILENCE, server.repos()).await;

        let said = gave_up.expect("it waits on").map(|_| ()).unwrap_err();
        assert_eq!(said.to_string(), "the server sent nothing for 60 seconds");
        assert_eq!(asked.elapsed().as_secs(), 60);
    }
}
