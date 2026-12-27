//! The tasks that a task waits for: how they are read, and what is refused. Both databases
//! use the same SQL (ADR 0067).

use std::collections::HashSet;

use crate::{Blocker, Error, Link, NewTask, Task, check_text, invalid, shown};

/// The most tasks that one task can wait for.
const MAX_BLOCKERS: usize = 100;

/// The most links that a refusal names.
const SHOWN_LINKS: usize = 5;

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
    let named = left.iter().take(SHOWN_LINKS);
    let named = named.map(|l| format!("{} waits for {}", shown(&l.task), shown(&l.blocker)));
    let mut named = named.collect::<Vec<_>>().join(", ");
    if left.len() > SHOWN_LINKS {
        named += &format!(" and {} more", left.len() - SHOWN_LINKS);
    }
    Err(Error::Refused {
        code: "has_links".into(),
        message: format!(
            "{} is in links that a deleted task left: {named}; remove them first",
            shown(id)
        ),
    })
}

/// The state in which a caller sees the task in `table`: `waiting` if it is open and one of
/// its blockers is not done or not there. No row has that word.
pub(crate) fn reported(table: &str) -> String {
    format!(
        "CASE WHEN {table}.state = 'open' AND EXISTS (
           SELECT 1 FROM task_blockers l LEFT JOIN tasks d ON d.id = l.blocker
           WHERE l.task = {table}.id AND COALESCE(d.state, 'missing') <> 'done')
         THEN 'waiting' ELSE {table}.state END"
    )
}

/// Reads `columns` of the tasks that `filter` leaves, then the reported state, a blocker and
/// the blocker's reported state. A task has one row for each blocker, and one if it has none.
/// All of it is from one moment. `tasks` comes first, as in an upgrade, so that the two
/// cannot deadlock.
pub(crate) fn select(columns: &str, filter: &str) -> String {
    let (state, blocker_state) = (reported("tasks"), reported("b"));
    format!(
        "SELECT {columns}, {state}, k.blocker,
           COALESCE((SELECT {blocker_state} FROM tasks b WHERE b.id = k.blocker), 'missing')
         FROM tasks LEFT JOIN task_blockers k ON k.task = tasks.id {filter} ORDER BY id"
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
