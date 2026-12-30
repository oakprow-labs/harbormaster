//! The commands `harbormaster set-repo-limit` and `harbormaster list-repos` (ADR 0066).

use std::io::{self, ErrorKind, Write};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::{Server, accepted};
use crate::commands::{Failure, say, warn};
use crate::hint::{self, word};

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

impl Server<'_> {
    async fn repos(&mut self) -> Result<Vec<Repo>, Failure> {
        let reply = self.ask(&json!({"op": "list_repos"})).await?;
        let mut reply = accepted(reply)?;
        let repos = reply.get_mut("repos").map(Value::take);
        repos
            .and_then(|repos| serde_json::from_value(repos).ok())
            .ok_or_else(|| self.is_another())
    }
}
