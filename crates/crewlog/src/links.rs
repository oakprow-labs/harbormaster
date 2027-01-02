//! The tasks that a task waits for: how they are read, and what is refused. Both databases
//! use the same SQL (ADR 0067).

use std::collections::{HashMap, HashSet};

use crate::{Blocker, Error, Link, NewTask, Task, check_text, invalid, shown};

/// The most tasks that one task can wait for.
const MAX_BLOCKERS: usize = 100;

/// The most links or blockers that a refusal names.
const SHOWN: usize = 5;

/// Refuses blockers that no task can have, whatever tasks there are.
pub(crate) fn check(new: &NewTask) -> Result<(), Error> {
    if new.blocked_by.len() > MAX_BLOCKERS {
        return Err(invalid(format!(
            "`blocked_by` must have at most {MAX_BLOCKERS} ids, not {}",
            new.blocked_by.len()
        )));
    }
    let mut seen = HashSet::new();
    for id in &new.blocked_by {
        check_text("blocked_by", id)?;
        if *id == new.id {
            return Err(invalid("a task cannot wait for itself".into()));
        }
        if !seen.insert(id) {
            return Err(invalid(format!("`blocked_by` has {} twice", shown(id))));
        }
    }
    Ok(())
}

/// Refuses the id of a new task that is still in `left`: links of a task whose row someone
/// deleted by hand.
pub(crate) fn check_none_left(id: &str, left: &[Link]) -> Result<(), Error> {
    if left.is_empty() {
        return Ok(());
    }
    let named = left.iter();
    let named = named.map(|l| format!("{} waits for {}", shown(&l.task), shown(&l.blocker)));
    Err(Error::Refused {
        code: "has_links".into(),
        message: format!(
            "{} is in links that a deleted task left: {}; remove them first",
            shown(id),
            first(named.collect())
        ),
    })
}

/// Refuses a claim or takeover of a task that waits for others. The claim statements have the
/// same rule, in `waits`.
pub(crate) fn check_ready(task: &Task) -> Result<(), Error> {
    let unfinished = task.blocked_by.iter().filter(|b| b.state != "done");
    let named = unfinished.map(|b| format!("{} ({})", shown(&b.id), shown(&b.state)));
    let named: Vec<_> = named.collect();
    if named.is_empty() {
        return Ok(());
    }
    Err(Error::Refused {
        code: "waiting".into(),
        message: format!("{} is waiting for {}", shown(&task.id), first(named)),
    })
}

/// The first of `named` in one line, and how many more there are.
fn first(mut named: Vec<String>) -> String {
    let more = named.len().saturating_sub(SHOWN);
    named.truncate(SHOWN);
    let named = named.join(", ");
    if more == 0 {
        named
    } else {
        format!("{named} and {more} more")
    }
}

/// Whether the task in `table` has a blocker that is not done or not there.
pub(crate) fn waits(table: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM task_blockers l LEFT JOIN tasks d ON d.id = l.blocker
           WHERE l.task = {table}.id AND COALESCE(d.state, 'missing') <> 'done')"
    )
}

/// The state in which a caller sees the task in `table`: `waiting` if it is open and `waits`.
/// No row has that word.
pub(crate) fn reported(table: &str) -> String {
    format!(
        "CASE WHEN {table}.state = 'open' AND {} THEN 'waiting' ELSE {table}.state END",
        waits(table)
    )
}

/// The state of the blocker of the link `k`, as a caller sees it.
pub(crate) fn blocker_state() -> String {
    format!(
        "COALESCE((SELECT {} FROM tasks b WHERE b.id = k.blocker), 'missing')",
        reported("b")
    )
}

/// Whether a list with `state` has only tasks that have not ended.
pub(crate) fn unfinished(state: Option<&str>) -> bool {
    matches!(state, Some("open" | "waiting" | "claimed"))
}

/// The condition on `tasks` for a list with `state`, which is bound to `param`. It asks for
/// the stored state first, so that only an open task is asked whether it waits, and names
/// the ended states in the words of the index of the unfinished tasks.
pub(crate) fn filter(state: Option<&str>, param: &str) -> String {
    let waits = waits("tasks");
    let stored = match state {
        None => return "TRUE".into(),
        Some("open") => format!("tasks.state = {param} AND NOT {waits}"),
        Some("waiting") => {
            format!("(tasks.state = {param} OR tasks.state = 'open' AND {waits})")
        }
        Some(_) => format!("tasks.state = {param}"),
    };
    if unfinished(state) {
        format!("tasks.state NOT IN ('done', 'failed', 'cancelled') AND {stored}")
    } else {
        stored
    }
}

/// Reads `columns` of the tasks that `filter` leaves, then the reported state, a blocker and
/// the blocker's reported state. A task has one row for each blocker, and one if it has none.
/// All of it is from one moment. `tasks` comes first, as in an upgrade, so that the two
/// cannot deadlock.
pub(crate) fn select(columns: &str, filter: &str) -> String {
    let (state, blocker_state) = (reported("tasks"), blocker_state());
    format!(
        "SELECT {columns}, {state}, k.blocker, {blocker_state}
         FROM tasks LEFT JOIN task_blockers k ON k.task = tasks.id {filter} ORDER BY id"
    )
}

/// Reads `columns` of the one task whose id `pick` chooses, with its reported state, one row
/// for each blocker, and the blocker's reported state. `pick` is a query of its own, so a
/// `LIMIT 1` on it chooses the id before the blockers repeat the rows.
pub(crate) fn select_picked(columns: &str, pick: &str) -> String {
    let (state, blocker_state) = (reported("tasks"), blocker_state());
    format!(
        "SELECT {columns}, {state}, k.blocker, {blocker_state}
         FROM (SELECT id AS pick_id FROM ({pick}) p0) p
         JOIN tasks ON tasks.id = p.pick_id
         LEFT JOIN task_blockers k ON k.task = tasks.id
         ORDER BY tasks.id"
    )
}

/// One task for the rows of each id, which must follow each other.
pub(crate) fn gather(rows: Vec<(Task, Option<Blocker>)>) -> Vec<Task> {
    let mut tasks: Vec<Task> = Vec::new();
    for (mut task, blocker) in rows {
        match tasks.last_mut() {
            Some(last) if last.id == task.id => last.blocked_by.extend(blocker),
            _ => {
                task.blocked_by.extend(blocker);
                tasks.push(task);
            }
        }
    }
    for task in &mut tasks {
        task.blocked_by.sort_by(|a, b| a.id.cmp(&b.id));
    }
    tasks
}

/// The blockers of each task, in the order of `links`. They are found by the id of the task:
/// a Postgres database that is not in UTF-8 has another order of ids than Rust.
pub(crate) fn by_task(links: Vec<Link>) -> HashMap<String, Vec<String>> {
    let mut blockers: HashMap<_, Vec<_>> = HashMap::new();
    for link in links {
        blockers.entry(link.task).or_default().push(link.blocker);
    }
    blockers
}

/// A row of a list that reads the tasks and the links apart.
pub(crate) enum Listed {
    /// A task in its stored state.
    Task(Task),
    /// The id of a task, and one that it waits for.
    Link(String, Blocker),
}

/// The tasks of `rows`, which can come in any order, in the order of their ids' bytes. Each
/// has the blockers of its links and the state a caller sees, by the rule of `waits`.
pub(crate) fn assemble(rows: Vec<Listed>) -> Vec<Task> {
    let mut tasks = Vec::new();
    let mut links = Vec::new();
    for row in rows {
        match row {
            Listed::Task(task) => tasks.push(task),
            Listed::Link(task, blocker) => links.push((task, blocker)),
        }
    }
    tasks.sort_unstable_by(|a: &Task, b| a.id.cmp(&b.id));
    for (id, blocker) in links {
        // A link whose task is not there is in no list.
        if let Ok(at) = tasks.binary_search_by(|t| t.id.cmp(&id)) {
            tasks[at].blocked_by.push(blocker);
        }
    }
    for task in &mut tasks {
        task.blocked_by.sort_by(|a, b| a.id.cmp(&b.id));
        if task.state == "open" && task.blocked_by.iter().any(|b| b.state != "done") {
            task.state = "waiting".into();
        }
    }
    tasks
}
