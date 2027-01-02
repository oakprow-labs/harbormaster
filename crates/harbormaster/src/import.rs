//! The command `harbormaster import-plan` (IMPORT-2, ADR 0215).

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};

use serde::Deserialize;
use serde_json::{Value, json};

use harbormaster::plan::{self, Item};

use crate::client::{Server, accepted};
use crate::commands::{Failure, now, say, warn};
use crate::hint::word;

/// Who makes the tasks and writes the notes. A task of anyone else is left alone.
const AUTHOR: &str = "harbormaster";

const NEW_TITLE: &str = "The plan changed the title to: ";

#[derive(Deserialize)]
struct Listed {
    id: String,
    state: String,
    created_by: Option<String>,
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
    state: String,
}

#[derive(Deserialize)]
struct Note {
    id: String,
    ts: i64,
    author: String,
    body: String,
}

/// What an import did with an item.
enum Done {
    /// With a report if the new task waits for one that is cancelled.
    Made(Option<String>),
    Noted,
    Unchanged,
}

/// Why an item was not imported.
enum Left {
    /// This one only. The others still are.
    Item(String),
    /// Nothing more can be done.
    All(Failure),
}

impl From<Failure> for Left {
    fn from(e: Failure) -> Self {
        Self::All(e)
    }
}

/// What was on the board before the import.
struct Board {
    tasks: HashMap<String, Listed>,
    /// The tasks that a new one can wait for.
    linkable: HashSet<String>,
}

impl Board {
    /// The task of an item, unless there is none or somebody else made it.
    fn own(&self, id: &str) -> Option<&Listed> {
        let task = self.tasks.get(id);
        task.filter(|t| t.created_by.as_deref() == Some(AUTHOR))
    }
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
    // A server without links has no `list_repos` either. It would make the tasks that wait
    // for nothing and then refuse the first link.
    server.call(&json!({"op": "list_repos"})).await?;
    let tasks = server.list_tasks().await?;
    let mut board = Board {
        tasks: tasks.into_iter().map(|t| (t.id.clone(), t)).collect(),
        linkable: HashSet::new(),
    };
    let own = board.tasks.keys().filter(|id| board.own(id).is_some());
    board.linkable = own.cloned().collect();
    // Only what the reader accepts counts as finished, and not while its task goes on.
    let finished: HashSet<&str> = plan
        .items
        .iter()
        .filter(|item| item.importable && item.done)
        .map(|item| item.id.as_str())
        .filter(|id| {
            let state = board.own(id).map(|t| t.state.as_str());
            matches!(state, None | Some("done" | "cancelled"))
        })
        .collect();

    let (mut made, mut noted) = (0, 0);
    let mut reported = !plan.problems.is_empty();
    for item in plan.items.iter().filter(|item| item.importable) {
        match import(&mut server, &mut board, item, &finished).await {
            Ok(Done::Made(report)) => {
                made += 1;
                if let Some(why) = report {
                    warn(&why);
                    reported = true;
                }
            }
            Ok(Done::Noted) => noted += 1,
            Ok(Done::Unchanged) => {}
            Err(Left::Item(why)) => {
                warn(&why);
                reported = true;
            }
            Err(Left::All(e)) => return Err(e),
        }
    }
    let unchanged = plan.items.len() - made - noted;
    say(&format!(
        "tasks made: {made}, notes written: {noted}, items left unchanged: {unchanged}"
    ));
    if reported {
        return Err("problems were reported; see above".into());
    }
    Ok(())
}

async fn import(
    server: &mut Server<'_>,
    board: &mut Board,
    item: &Item,
    finished: &HashSet<&str>,
) -> Result<Done, Left> {
    let id = item.id.as_str();
    let depends_on = item.depends_on.as_deref().unwrap_or_default();
    let wanted: Vec<&str> = depends_on
        .iter()
        .map(String::as_str)
        .filter(|dep| !finished.contains(dep))
        .collect();

    if item.done {
        return match board.own(id).map(|t| t.state.as_str()) {
            None | Some("done" | "cancelled") => Ok(Done::Unchanged),
            Some(state) => Err(Left::Item(format!(
                "{id} is ticked in the plan but its task is {state} on the board; nothing changed"
            ))),
        };
    }
    if board.tasks.contains_key(id) {
        if board.own(id).is_none() {
            return Err(Left::Item(format!(
                "{id} is taken by a task that {AUTHOR} did not make; nothing changed"
            )));
        }
        return compare(server, board, item, &wanted).await;
    }

    if let Some(missing) = wanted.iter().find(|dep| !board.linkable.contains(**dep)) {
        return Err(Left::Item(format!(
            "{id} waits for {missing}, which has no task to link to; nothing changed"
        )));
    }
    let mut request = json!({"op": "create_task", "id": id, "title": item.title,
        "created_by": AUTHOR, "brief": item.text});
    if !wanted.is_empty() {
        request["blocked_by"] = json!(wanted);
    }
    let reply = server.about(id, &request).await?;
    let Some(created) = reply.get("created").and_then(Value::as_bool) else {
        return Err(Left::All(
            format!("the server did not say whether {id} was created").into(),
        ));
    };
    board.linkable.insert(item.id.clone());
    if created {
        return Ok(Done::Made(waits_for_cancelled(board, id, &wanted)));
    }
    // Somebody made it since the tasks were listed, and the server does not compare links.
    compare(server, board, item, &wanted).await
}

/// A new task that waits for a cancelled one is never ready, which somebody has to know.
fn waits_for_cancelled(board: &Board, id: &str, wanted: &[&str]) -> Option<String> {
    let cancelled: Vec<&str> = wanted
        .iter()
        .copied()
        .filter(|dep| {
            board
                .tasks
                .get(*dep)
                .is_some_and(|t| t.state == "cancelled")
        })
        .collect();
    (!cancelled.is_empty()).then(|| {
        format!(
            "{id} was made, but it waits for a cancelled task: {}",
            cancelled.join(", ")
        )
    })
}

/// Reports links that differ from the plan, and writes a note if the text does.
async fn compare(
    server: &mut Server<'_>,
    board: &Board,
    item: &Item,
    wanted: &[&str],
) -> Result<Done, Left> {
    let id = item.id.as_str();
    let Some(task) = server.get_task(id).await? else {
        return Ok(Done::Unchanged);
    };
    if task.state == "done" {
        return Ok(Done::Unchanged);
    }
    // A finished task holds nothing up, so a link to it is not missed and not in the way.
    let added: Vec<&str> = wanted
        .iter()
        .copied()
        .filter(|dep| !task.blocked_by.iter().any(|b| b.id == *dep))
        .filter(|dep| board.tasks.get(*dep).is_none_or(|t| t.state != "done"))
        .collect();
    let dropped: Vec<&str> = task
        .blocked_by
        .iter()
        .filter(|b| b.state != "done" && !wanted.contains(&b.id.as_str()))
        .map(|b| b.id.as_str())
        .collect();
    let mut differs = Vec::new();
    if !added.is_empty() {
        differs.push(format!(
            "{id} has a new dependency on {} that its task does not have",
            words(&added)
        ));
    }
    if !dropped.is_empty() {
        differs.push(format!(
            "the plan no longer makes {id} wait for {}, but its task still does",
            words(&dropped)
        ));
    }
    if !differs.is_empty() {
        return Err(Left::Item(format!(
            "{}; nothing changed",
            differs.join("; ")
        )));
    }
    note(server, item, &task).await
}

/// Any session can make a task with any id.
fn words(ids: &[&str]) -> String {
    let words: Vec<String> = ids.iter().map(|id| word(id)).collect();
    words.join(", ")
}

/// Writes a note if the newest one of an import, or else the task, says something else
/// than the item.
async fn note(server: &mut Server<'_>, item: &Item, task: &Task) -> Result<Done, Left> {
    let id = item.id.as_str();
    let notes = server.list_notes(id).await?;
    let newest = notes
        .iter()
        .rfind(|n| n.author == AUTHOR && n.id.starts_with("plan-"));
    let (title, text) = match newest {
        Some(note) => note
            .body
            .strip_prefix(NEW_TITLE)
            .and_then(|body| body.split_once("\n\n"))
            .unwrap_or((&task.title, &note.body)),
        None => (
            task.title.as_str(),
            task.brief.as_deref().unwrap_or_default(),
        ),
    };
    if (title, text) == (item.title.as_str(), item.text.as_str()) {
        return Ok(Done::Unchanged);
    }
    // Also when the title goes back to the task's own, the note says so.
    let body = if item.title != task.title || title != task.title {
        format!("{NEW_TITLE}{}\n\n{}", item.title, item.text)
    } else {
        item.text.clone()
    };
    // The note before is part of the id, so a text that comes back is a new note, and two
    // imports of one change write one. Its time is later than that of the note before, so
    // that the newest is last in the list.
    let before = newest.map_or("", |n| n.id.as_str());
    let ts = newest.map_or(now(), |n| now().max(n.ts.saturating_add(1)));
    let note = note_id(&[id, &item.title, &item.text, before]);
    let request = json!({"op": "insert_note_on_task", "id": note, "ts": ts,
        "author": AUTHOR, "kind": "observation", "body": body, "task": id});
    let reply = server.about(id, &request).await?;
    if reply.get("ok") != Some(&Value::Bool(true)) {
        return Err(Left::All(
            format!("the server did not say ok for the note on {id}").into(),
        ));
    }
    Ok(Done::Noted)
}

/// FNV-1a over the parts.
fn note_id(parts: &[&str]) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in parts.join("\0").as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    format!("plan-{hash:016x}")
}

impl Server<'_> {
    /// Sends a request about one item. A refusal is that item's, and names it.
    async fn about(&mut self, id: &str, request: &Value) -> Result<Value, Left> {
        let reply = self.ask(request).await?;
        accepted(reply).map_err(|e| Left::Item(format!("{id}: {e}")))
    }

    async fn list_tasks(&mut self) -> Result<Vec<Listed>, Failure> {
        let reply = self.call(&json!({"op": "list_tasks"})).await?;
        let tasks = reply
            .get("tasks")
            .cloned()
            .and_then(|tasks| serde_json::from_value(tasks).ok());
        tasks.ok_or_else(|| self.is_another())
    }

    async fn get_task(&mut self, id: &str) -> Result<Option<Task>, Left> {
        let reply = self.about(id, &json!({"op": "get_task", "id": id})).await?;
        match reply.get("task") {
            Some(Value::Null) => Ok(None),
            Some(task) => serde_json::from_value(task.clone())
                .map(Some)
                .map_err(|_| Left::All(self.is_another())),
            None => Err(Left::All(self.is_another())),
        }
    }

    async fn list_notes(&mut self, id: &str) -> Result<Vec<Note>, Left> {
        let request = json!({"op": "list_notes", "task": id});
        let mut reply = self.about(id, &request).await?;
        let notes = reply.get_mut("notes").map(Value::take);
        notes
            .and_then(|notes| serde_json::from_value(notes).ok())
            .ok_or_else(|| Left::All(self.is_another()))
    }

    async fn call(&mut self, request: &Value) -> Result<Value, Failure> {
        let reply = self.ask(request).await?;
        accepted(reply)
    }
}
