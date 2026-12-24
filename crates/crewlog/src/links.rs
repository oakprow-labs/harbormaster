//! Reading the tasks that a task waits for. Both databases use the same SQL (ADR 0067).

use crate::{Blocker, Task};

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
