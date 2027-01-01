//! Databases that return other rows of one table than they were given: Postgres changes them
//! with a trigger, and Turso returns them in another order.

use crewlog::{Failure, FailureEvent, Lesson, Note, RepoLimit, SnapshotRow, Store, Task, TaskEnd};

use crate::place::Place;

pub const TABLES: [&str; 8] = [
    "tasks",
    "task_blockers",
    "notes",
    "repo_limits",
    "task_ends",
    "failures",
    "failure_events",
    "lessons",
];

/// Rows of `table`, in the order of a board, that `alter` makes the database return otherwise.
pub fn rows(table: &str) -> [SnapshotRow; 2] {
    ["B", "a"].map(|id| match table {
        "tasks" => SnapshotRow::Task {
            task: Task::new(id, "work"),
            blocked_by: vec![],
        },
        // The order that can differ here is that of the blockers of one task.
        "task_blockers" => SnapshotRow::Task {
            task: Task::new(id, "work"),
            blocked_by: vec!["B".into(), "a".into()],
        },
        "repo_limits" => SnapshotRow::RepoLimit(RepoLimit::new(id, 1)),
        "task_ends" => SnapshotRow::TaskEnd(TaskEnd::new(id, 1, "failed")),
        "notes" => SnapshotRow::Note(Note::new(id, 1, "ann", "k", "b")),
        "failures" => SnapshotRow::Failure(Failure::new(id, "t", 1, "test", "ann", 1, "broke")),
        "failure_events" => {
            SnapshotRow::FailureEvent(FailureEvent::new(id, id, 1, "rerun", "ann", "ok"))
        }
        "lessons" => SnapshotRow::Lesson(Lesson::new(id, "f", "web", vec![], "look")),
        _ => panic!("no rows for {table}"),
    })
}

/// Makes `table` in the empty database `place`. The Turso one sorts `a` before `B`.
pub async fn alter(place: &Place, s: &impl Store, table: &str) {
    let (changed, turso) = match table {
        "tasks" => (
            "title",
            "id TEXT COLLATE NOCASE PRIMARY KEY, title TEXT NOT NULL, state TEXT NOT NULL,
             owner TEXT, version INTEGER NOT NULL, lease_until INTEGER, repo TEXT,
             assignee TEXT, created_by TEXT, created_at INTEGER, updated_at INTEGER, brief TEXT",
        ),
        "task_blockers" => (
            "blocker",
            "task TEXT NOT NULL, blocker TEXT COLLATE NOCASE NOT NULL,
             PRIMARY KEY (task, blocker)",
        ),
        "repo_limits" => (
            "repo",
            "repo TEXT COLLATE NOCASE PRIMARY KEY, max_claims INTEGER NOT NULL",
        ),
        "task_ends" => (
            "state",
            "task TEXT COLLATE NOCASE NOT NULL, version INTEGER NOT NULL, state TEXT NOT NULL,
             owner TEXT, ended_at INTEGER, PRIMARY KEY (task, version)",
        ),
        "notes" => (
            "body",
            "id TEXT COLLATE NOCASE PRIMARY KEY, ts INTEGER NOT NULL, author TEXT NOT NULL,
             kind TEXT NOT NULL, body TEXT NOT NULL",
        ),
        "failures" => (
            "summary",
            "id TEXT COLLATE NOCASE PRIMARY KEY, task TEXT NOT NULL,
             claim_version INTEGER NOT NULL, kind TEXT NOT NULL, author TEXT NOT NULL,
             ts INTEGER NOT NULL, start_commit TEXT NOT NULL, fingerprint TEXT NOT NULL,
             summary TEXT NOT NULL, files TEXT NOT NULL, parent TEXT",
        ),
        "failure_events" => (
            "result",
            "id TEXT PRIMARY KEY, failure TEXT COLLATE NOCASE NOT NULL, ts INTEGER NOT NULL,
             what TEXT NOT NULL, author TEXT NOT NULL, result TEXT NOT NULL",
        ),
        "lessons" => (
            "text",
            "id TEXT COLLATE NOCASE PRIMARY KEY, failure TEXT NOT NULL, repo TEXT NOT NULL,
             paths TEXT NOT NULL, text TEXT NOT NULL, state TEXT NOT NULL,
             times_shown INTEGER NOT NULL, times_failed_after INTEGER NOT NULL, test TEXT",
        ),
        _ => panic!("no columns for {table}"),
    };
    let sql = if matches!(place, Place::Turso { .. }) {
        vec![format!("CREATE TABLE {table} ({turso})")]
    } else {
        s.migrate().await.unwrap();
        vec![
            format!(
                "CREATE FUNCTION change() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN NEW.{changed} := NEW.{changed} || '+'; RETURN NEW; END $$"
            ),
            format!(
                "CREATE TRIGGER change BEFORE INSERT ON {table}
                 FOR EACH ROW EXECUTE FUNCTION change()"
            ),
        ]
    };
    place.sql(&sql).await;
}
