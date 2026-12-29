//! The command `harbormaster import-plan` (IMPORT-2).

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

use harbormaster::plan;

use crate::commands::{Failure, SILENCE, broke, reach, silent, warn};

const AUTHOR: &str = "harbormaster";

#[derive(Deserialize)]
struct Listed {
    id: String,
    state: String,
}

#[derive(Deserialize)]
struct Task {
    title: String,
    state: String,
    brief: Option<String>,
    #[serde(default)]
    blocked_by: Vec<Blocker>,
}

#[derive(Deserialize)]
struct Blocker {
    id: String,
}

/// Reads a plan from standard input and puts its open, importable items on the board.
pub async fn run(addr: &str) -> Result<(), Failure> {
    let mut input = String::new();
    io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| format!("cannot read the plan from standard input: {e}"))?;
    let plan = plan::read(&input);
    for problem in &plan.problems {
        warn(&format!("plan line {}: {}", problem.line, problem.message));
    }
    if !plan.problems.is_empty() && plan.items.iter().all(|item| !item.importable) {
        return Err("the plan has problems; nothing was imported".into());
    }

    let mut server = Server::reach(addr).await?;
    let listed = server.list_tasks().await?;
    let states: HashMap<String, String> = listed
        .into_iter()
        .map(|task| (task.id, task.state))
        .collect();
    let mut known: HashSet<String> = states.keys().cloned().collect();
    let done: HashMap<&str, bool> = plan
        .items
        .iter()
        .map(|item| (item.id.as_str(), item.done))
        .collect();
    let mut conflict = false;
    let mut ticked_open = HashSet::new();
    for item in &plan.items {
        if !item.importable || !item.done {
            continue;
        }
        if let Some(state) = states.get(&item.id)
            && state != "done"
        {
            warn(&format!(
                "{} is ticked in the plan but its task is {state} on the board; nothing changed",
                item.id
            ));
            conflict = true;
            ticked_open.insert(item.id.as_str());
        }
    }

    // Check every item before changing anything, so that a conflict changes nothing.
    let mut actions = Vec::new();
    for item in &plan.items {
        if !item.importable || item.done {
            continue;
        }

        let wanted: Vec<String> = item
            .depends_on
            .iter()
            .flatten()
            .filter(|dep| {
                !done.get(dep.as_str()).copied().unwrap_or(false)
                    || ticked_open.contains(dep.as_str())
            })
            .cloned()
            .collect();

        if states.contains_key(&item.id) {
            let Some(task) = server.get_task(&item.id).await? else {
                continue;
            };
            if task.state == "done" {
                continue;
            }
            let existing: HashSet<&str> = task.blocked_by.iter().map(|b| b.id.as_str()).collect();
            let added: Vec<&str> = wanted
                .iter()
                .map(String::as_str)
                .filter(|dep| !existing.contains(dep))
                .collect();
            if !added.is_empty() {
                warn(&format!(
                    "{} has a new dependency on {} that its task does not have; nothing changed",
                    item.id,
                    added.join(", ")
                ));
                conflict = true;
                continue;
            }
            let remove: Vec<String> = existing
                .iter()
                .filter(|id| !wanted.iter().any(|w| w == *id))
                .map(|id| (*id).to_owned())
                .collect();
            let title_changed = task.title != item.title;
            let text_changed = task.brief.as_deref() != Some(item.text.as_str());
            let note = (title_changed || text_changed).then(|| {
                let body = if title_changed {
                    format!(
                        "The plan changed the title to: {}\n\n{}",
                        item.title, item.text
                    )
                } else {
                    item.text.clone()
                };
                (note_id(&item.id, &item.title, &item.text), body)
            });
            if !remove.is_empty() || note.is_some() {
                actions.push(Action::Update {
                    id: item.id.clone(),
                    remove,
                    note,
                });
            }
        } else {
            if let Some(missing) = wanted.iter().find(|dep| !known.contains(*dep)) {
                warn(&format!(
                    "{} waits for {missing}, which has no task to link to; nothing changed",
                    item.id
                ));
                conflict = true;
                continue;
            }
            actions.push(Action::Create {
                id: item.id.clone(),
                title: item.title.clone(),
                text: item.text.clone(),
                blocked_by: wanted,
            });
            known.insert(item.id.clone());
        }
    }

    if conflict {
        return Err("some items were reported and left unchanged".into());
    }

    for action in actions {
        match action {
            Action::Update { id, remove, note } => {
                for old in remove {
                    let reply = server.remove_blocker(&id, &old).await?;
                    if reply.get("removed") != Some(&Value::Bool(true)) {
                        return Err(format!(
                            "the server did not remove the dependency {old} of {id}"
                        )
                        .into());
                    }
                }
                if let Some((note, body)) = note {
                    server.insert_note_on_task(&id, &body, &note).await?;
                }
            }
            Action::Create {
                id,
                title,
                text,
                blocked_by,
            } => {
                let reply = server.create_task(&id, &title, &text, &blocked_by).await?;
                if reply.get("created") != Some(&Value::Bool(true))
                    && reply.get("created") != Some(&Value::Bool(false))
                {
                    return Err(format!("the server did not say whether {id} was created").into());
                }
            }
        }
    }
    Ok(())
}

enum Action {
    Update {
        id: String,
        remove: Vec<String>,
        note: Option<(String, String)>,
    },
    Create {
        id: String,
        title: String,
        text: String,
        blocked_by: Vec<String>,
    },
}

fn note_id(task: &str, title: &str, text: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for bytes in [
        task.as_bytes(),
        b"\0",
        title.as_bytes(),
        b"\0",
        text.as_bytes(),
    ] {
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
    }
    format!("plan-{hash:016x}")
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

struct Server<'a> {
    addr: &'a str,
    socket: BufReader<TcpStream>,
}

impl<'a> Server<'a> {
    async fn reach(addr: &'a str) -> Result<Self, Failure> {
        let socket = BufReader::new(reach(addr).await?);
        Ok(Self { addr, socket })
    }

    async fn list_tasks(&mut self) -> Result<Vec<Listed>, Failure> {
        let reply = self.call(&json!({"op": "list_tasks"})).await?;
        let tasks = reply
            .get("tasks")
            .cloned()
            .and_then(|tasks| serde_json::from_value(tasks).ok());
        tasks.ok_or_else(|| self.is_another())
    }

    async fn get_task(&mut self, id: &str) -> Result<Option<Task>, Failure> {
        let reply = self.call(&json!({"op": "get_task", "id": id})).await?;
        match reply.get("task") {
            Some(Value::Null) => Ok(None),
            Some(task) => serde_json::from_value(task.clone())
                .map(Some)
                .map_err(|_| self.is_another()),
            None => Err(self.is_another()),
        }
    }

    async fn create_task(
        &mut self,
        id: &str,
        title: &str,
        brief: &str,
        blocked_by: &[String],
    ) -> Result<Value, Failure> {
        let mut request = json!({"op": "create_task", "id": id, "title": title,
            "created_by": AUTHOR, "brief": brief});
        if !blocked_by.is_empty() {
            request["blocked_by"] = json!(blocked_by);
        }
        self.call(&request).await
    }

    async fn insert_note_on_task(
        &mut self,
        task: &str,
        body: &str,
        id: &str,
    ) -> Result<(), Failure> {
        let reply = self
            .call(&json!({"op": "insert_note_on_task", "id": id, "ts": now(),
                "author": AUTHOR, "kind": "observation", "body": body, "task": task}))
            .await?;
        if reply.get("ok") != Some(&Value::Bool(true)) {
            return Err(format!("the server did not say ok for the note on {task}").into());
        }
        Ok(())
    }

    async fn remove_blocker(&mut self, id: &str, blocker: &str) -> Result<Value, Failure> {
        self.call(&json!({"op": "remove_blocker", "id": id, "blocker": blocker}))
            .await
    }

    async fn call(&mut self, request: &Value) -> Result<Value, Failure> {
        let reply = self.ask(request).await?;
        accepted(reply)
    }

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

fn accepted(reply: Value) -> Result<Value, Failure> {
    match reply.get("error").and_then(Value::as_str) {
        Some(e) if e.starts_with("bad request: unknown variant") => {
            Err("the server is too old for this; upgrade it".into())
        }
        Some(e) => Err(format!("the server refused: {e}").into()),
        None => Ok(reply),
    }
}
