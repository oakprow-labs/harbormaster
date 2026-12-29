//! `Store::snapshot`: every row and every column, all as they were at one moment. Each
//! test runs on every database in `place`.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crewlog::{Db, Error, Note, SCHEMA_NUMBER, Snapshot, Store};

mod place;

use place::{Column, Place};

#[tokio::test]
async fn an_empty_board_gives_an_empty_snapshot() {
    for place in Place::all("empty") {
        let snapshot = place.store().await.snapshot().await.unwrap();
        assert_eq!(snapshot, Snapshot::default(), "{}", place.name());
    }
}

/// The server holds its database, so the store does too.
#[tokio::test]
async fn a_snapshot_has_every_row_in_the_same_order_on_every_database() {
    for place in Place::all("rows") {
        let s = place.store().await;
        s.hold().await.unwrap();
        // A locale's order would put `a` before `B`.
        for id in ["a", "é", "B"] {
            s.insert_task(id, "work", 10).await.unwrap();
        }
        assert!(s.claim_task_leased("a", "ann", 0, 20, 30).await.unwrap());
        let under_claim = Note::new("n-a", 5, "ann", "observation", "line 1\nline 2");
        assert!(
            s.insert_note_fenced(&under_claim, "a", "ann", 1, 21)
                .await
                .unwrap()
        );
        for (id, ts) in [("n-é", 5), ("n-B", 5), ("n-z", -1)] {
            let note = Note::new(id, ts, "bob", "decision", "");
            s.insert_note(&note, 22).await.unwrap();
        }

        let snapshot = s.snapshot().await.unwrap();

        let mut tasks = Vec::new();
        for id in ["B", "a", "é"] {
            tasks.extend(s.get_task(id).await.unwrap());
        }
        let mut notes = Vec::new();
        for id in ["n-z", "n-B", "n-a", "n-é"] {
            notes.extend(s.get_note(id).await.unwrap());
        }
        assert_eq!((tasks.len(), notes.len()), (3, 4), "{}", place.name());
        assert_eq!(snapshot.tasks, tasks, "{}", place.name());
        assert_eq!(snapshot.notes, notes, "{}", place.name());
    }
}

/// Puts a value of its own in every column the database really has, and returns the
/// columns whose value is not in a snapshot under the column's name.
async fn left_out(place: &Place) -> Vec<String> {
    drop(place.store().await);
    let columns: Vec<_> = place
        .columns()
        .await
        .into_iter()
        .filter(|c| c.table != "schema_version")
        .collect();
    let is_json = |c: &Column| {
        matches!(
            (c.table.as_str(), c.name.as_str()),
            ("failures", "files") | ("lessons", "paths")
        )
    };
    let value = |i: usize, c: &Column, quote: char| {
        if is_json(c) {
            let inner = format!("{}.{}", c.table, c.name);
            match (c.table.as_str(), c.name.as_str()) {
                ("failures", "files") => {
                    format!("[{{\"name\":\"{inner}\",\"hash\":\"h\",\"size\":1}}]")
                }
                _ => format!("[\"{inner}\"]"),
            }
        } else if c.is_text {
            format!("{quote}{}.{}{quote}", c.table, c.name)
        } else {
            (1000 + i).to_string()
        }
    };
    let tables: HashSet<_> = columns.iter().map(|c| c.table.as_str()).collect();
    let mut inserts = Vec::new();
    for table in tables {
        let own = || {
            let all = columns.iter().enumerate();
            all.filter(move |(_, c)| c.table == table)
        };
        let names: Vec<_> = own().map(|(_, c)| c.name.as_str()).collect();
        let values: Vec<_> = own()
            .map(|(i, c)| {
                if is_json(c) {
                    format!("'{}'", value(i, c, '\''))
                } else {
                    value(i, c, '\'')
                }
            })
            .collect();
        inserts.push(format!(
            "INSERT INTO {table} ({}) VALUES ({})",
            names.join(", "),
            values.join(", ")
        ));
    }
    place.sql(&inserts).await;

    let shown = format!("{:?}", place.store().await.snapshot().await.unwrap());
    let is_shown = |i: usize, c: &Column| {
        if is_json(c) {
            let inner = format!("{}.{}", c.table, c.name);
            shown.contains(&format!("{}: ", c.name)) && shown.contains(&format!("\"{inner}\""))
        } else {
            let value = value(i, c, '"');
            shown.contains(&format!("{}: {value}", c.name))
                || shown.contains(&format!("{}: Some({value})", c.name))
        }
    };
    columns
        .iter()
        .enumerate()
        .filter(|(i, c)| !is_shown(*i, c))
        .map(|(_, c)| format!("{}.{}", c.table, c.name))
        .collect()
}

/// `schema_version` is the one table a snapshot leaves out: it describes the database,
/// not the board.
#[tokio::test]
async fn a_snapshot_leaves_out_no_column_of_any_table() {
    for place in Place::all("columns") {
        assert_eq!(left_out(&place).await, [""; 0], "{}", place.name());

        // The check itself must notice a column or a table that nobody reads.
        let forget = [
            "DELETE FROM tasks",
            "DELETE FROM notes",
            "DELETE FROM repo_limits",
            "DELETE FROM task_blockers",
            "DELETE FROM task_ends",
            "DELETE FROM failures",
            "DELETE FROM failure_events",
            "DELETE FROM lessons",
            "ALTER TABLE tasks ADD COLUMN forgotten TEXT",
            "ALTER TABLE notes ADD COLUMN lost BIGINT",
            "CREATE TABLE extra (id TEXT PRIMARY KEY)",
        ];
        place.sql(&forget.map(str::to_owned)).await;
        assert_eq!(
            left_out(&place).await,
            ["extra.id", "notes.lost", "tasks.forgotten"],
            "{}",
            place.name()
        );
    }
}

/// Finishes task after task, and adds the note of each once the task is finished.
async fn finish_then_note(s: Arc<Db>, stop: Arc<AtomicBool>) {
    for i in 0.. {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let id = format!("t{i}");
        s.insert_task(&id, "x", 0).await.unwrap();
        assert!(s.claim_task_leased(&id, "ann", 0, 0, 30).await.unwrap());
        assert!(s.finish_task(&id, "ann", 1, 1, "done").await.unwrap());
        let note = Note::new(&id, i, "ann", "handoff", "finished");
        s.insert_note(&note, 1).await.unwrap();
    }
}

/// At any one moment every note's task is finished, and at most the newest finished task
/// has no note yet. Tables read at two moments break one or the other, whichever is read
/// first. The long titles make reading take longer than several writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_snapshot_taken_during_writes_shows_one_moment() {
    const DIFFERENT: usize = 50;
    for place in Place::all("moment") {
        let s = Arc::new(place.store().await);
        let long = "x".repeat(10_000);
        for i in 0..100 {
            s.insert_task(&format!("open{i}"), &long, 0).await.unwrap();
        }
        let stop = Arc::new(AtomicBool::new(false));
        let writer = tokio::spawn(finish_then_note(Arc::clone(&s), Arc::clone(&stop)));
        let taking = async {
            let mut seen = HashSet::new();
            while seen.len() < DIFFERENT {
                assert!(!writer.is_finished(), "{}: the writer failed", place.name());
                let snapshot = s.snapshot().await.unwrap();
                let finished: HashSet<_> = snapshot
                    .tasks
                    .iter()
                    .filter(|t| t.state == "done")
                    .map(|t| t.id.as_str())
                    .collect();
                for note in &snapshot.notes {
                    assert!(
                        finished.contains(note.id.as_str()),
                        "{}: note {} is there and its task is not finished",
                        place.name(),
                        note.id
                    );
                }
                let without_note = finished.len() - snapshot.notes.len();
                assert!(
                    without_note <= 1,
                    "{}: {without_note} finished tasks have no note",
                    place.name()
                );
                seen.insert(snapshot.notes.len());
            }
        };
        tokio::time::timeout(Duration::from_secs(120), taking)
            .await
            .expect("the writer must keep adding notes");
        // A Turso write never waits, so the writer cannot be aborted.
        stop.store(true, Ordering::Relaxed);
        writer.await.unwrap();
    }
}

/// The transaction is over once the rows are in memory, so whoever sends them slowly
/// does not hold up a checkpoint.
#[tokio::test]
async fn a_snapshot_in_memory_blocks_no_checkpoint() {
    for place in Place::all("checkpoint") {
        let s = place.store().await;
        s.insert_task("t", "x", 0).await.unwrap();
        let snapshot = s.snapshot().await.unwrap();
        s.insert_task("u", "x", 0).await.unwrap();
        if let Db::Turso(turso) = &s {
            turso.checkpoint().await.unwrap();
        }
        assert_eq!(snapshot.tasks.len(), 1, "{}", place.name());
    }
}

/// A server that lost its lock still reads a database that a newer version has upgraded.
/// A snapshot of it would leave out what this build does not know.
#[tokio::test]
async fn a_database_from_a_newer_or_an_older_version_gives_no_snapshot() {
    for place in Place::all("other") {
        let s = place.store().await;
        for (number, says) in [
            (SCHEMA_NUMBER + 1, "use a newer one"),
            (SCHEMA_NUMBER - 1, "has not been upgraded"),
        ] {
            let sql = format!("UPDATE schema_version SET version = {number}");
            place.sql(&[sql]).await;
            let result = s.snapshot().await;
            assert!(
                matches!(&result, Err(Error::Unsupported(e)) if e.contains(says)),
                "{}, number {number}: {result:?}",
                place.name()
            );
        }
    }
}
