//! Reopening a failed or cancelled task (ADR 0068). Each test runs on every database in
//! `place`, and on a Postgres store that holds its database, as a server's does.

use crewlog::{Db, Error, NewTask, Note, SCHEMA_NUMBER, Snapshot, Store, Task, TaskEnd};

mod place;

use place::Place;

/// What a build that cancels tasks but cannot reopen them leaves, in types that both
/// databases know.
const NUMBER_5: [&str; 6] = [
    "CREATE TABLE notes (id TEXT PRIMARY KEY, ts BIGINT NOT NULL, author TEXT NOT NULL,
     kind TEXT NOT NULL, body TEXT NOT NULL, task TEXT, received_at BIGINT)",
    "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL, state TEXT NOT NULL,
     owner TEXT, version BIGINT NOT NULL, lease_until BIGINT, repo TEXT, assignee TEXT,
     created_by TEXT, created_at BIGINT, updated_at BIGINT, brief TEXT)",
    "CREATE TABLE repo_limits (repo TEXT PRIMARY KEY, max_claims BIGINT NOT NULL)",
    "CREATE TABLE task_blockers (task TEXT NOT NULL, blocker TEXT NOT NULL,
     PRIMARY KEY (task, blocker))",
    "CREATE TABLE schema_version (id INTEGER PRIMARY KEY, version BIGINT NOT NULL)",
    "INSERT INTO schema_version VALUES (1, 5)",
];

async fn boards(test: &str) -> Vec<(Place, Db)> {
    let mut boards = Vec::new();
    for held in [false, true] {
        for place in Place::all(test) {
            if held && !matches!(place, Place::Postgres { .. }) {
                continue;
            }
            let s = place.store().await;
            if held {
                s.hold().await.unwrap();
            }
            boards.push((place, s));
        }
    }
    boards
}

async fn get(s: &Db, id: &str) -> Task {
    s.get_task(id).await.unwrap().unwrap()
}

async fn ends(s: &Db) -> Vec<TaskEnd> {
    s.snapshot().await.unwrap().task_ends
}

fn end(task: &str, version: i64, state: &str, owner: Option<&str>, ended_at: i64) -> TaskEnd {
    let mut end = TaskEnd::new(task, version, state);
    end.owner = owner.map(str::to_owned);
    end.ended_at = Some(ended_at);
    end
}

/// Claims `id` as `owner` at second 100 and finishes it as `outcome` at second 101.
async fn finish(s: &Db, id: &str, owner: &str, outcome: &str) {
    let version = get(s, id).await.version;
    assert!(
        s.claim_task_leased(id, owner, version, 100, 30)
            .await
            .unwrap()
    );
    assert!(
        s.finish_task(id, owner, version + 1, 101, outcome)
            .await
            .unwrap()
    );
}

/// What `reopen_task` at second 500 leaves of `before`.
fn reopened(before: &Task) -> Task {
    let mut t = before.clone();
    t.state = "open".into();
    t.owner = None;
    t.lease_until = None;
    t.version += 1;
    t.updated_at = Some(500);
    t
}

/// `reopen_task` answers false and nothing changes.
async fn refused(s: &Db, id: &str, version: i64, name: &str) {
    let before = s.snapshot().await.unwrap();
    assert!(
        !s.reopen_task(id, version, 500).await.unwrap(),
        "{name} {id}"
    );
    assert_eq!(s.snapshot().await.unwrap(), before, "{name} {id}");
}

#[tokio::test]
async fn only_a_failed_or_cancelled_task_is_reopened() {
    for (place, s) in boards("reopen_states").await {
        let name = place.name();
        for id in [
            "open",
            "live",
            "lapsed",
            "endless",
            "done",
            "failed",
            "cancelled",
            "blocker",
        ] {
            s.insert_task(id, "x", 0).await.unwrap();
        }
        let mut waiting = NewTask::new("waiting", "x", "lead");
        waiting.blocked_by = vec!["blocker".into()];
        s.create_task(&waiting, 1).await.unwrap();
        for (id, now) in [("live", i64::MAX - 100), ("lapsed", 1), ("endless", 1)] {
            assert!(s.claim_task_leased(id, "ann", 0, now, 30).await.unwrap());
        }
        place
            .sql(&["UPDATE tasks SET lease_until = NULL WHERE id = 'endless'".into()])
            .await;
        finish(&s, "done", "ann", "done").await;
        finish(&s, "failed", "ann", "failed").await;
        assert!(s.cancel_task("cancelled", 0, 101).await.unwrap());

        for id in ["open", "waiting", "live", "lapsed", "endless", "done"] {
            let version = get(&s, id).await.version;
            refused(&s, id, version, name).await;
        }
        refused(&s, "no such task", 0, name).await;
        for id in ["failed", "cancelled"] {
            let before = get(&s, id).await;
            for version in [before.version - 1, before.version + 1] {
                refused(&s, id, version, name).await;
            }
            assert!(s.reopen_task(id, before.version, 500).await.unwrap());
            assert_eq!(get(&s, id).await, reopened(&before), "{name}");
            refused(&s, id, before.version, name).await;
            refused(&s, id, before.version + 1, name).await;
        }
    }
}

#[tokio::test]
async fn each_end_is_recorded_before_the_task_is_reopened() {
    for (place, s) in boards("reopen_ends").await {
        let name = place.name();
        s.insert_task("t", "x", 0).await.unwrap();
        s.insert_task("B", "x", 0).await.unwrap();
        finish(&s, "t", "ann", "failed").await;
        assert!(s.reopen_task("t", 1, 200).await.unwrap(), "{name}");
        finish(&s, "t", "bob", "failed").await;
        assert!(s.reopen_task("t", 3, 201).await.unwrap(), "{name}");
        assert!(s.cancel_task("t", 4, 202).await.unwrap(), "{name}");
        assert!(s.reopen_task("t", 5, 203).await.unwrap(), "{name}");
        assert!(s.cancel_task("B", 0, 204).await.unwrap(), "{name}");
        assert!(s.reopen_task("B", 1, 205).await.unwrap(), "{name}");

        let expected = [
            end("B", 1, "cancelled", None, 204),
            end("t", 1, "failed", Some("ann"), 101),
            end("t", 3, "failed", Some("bob"), 101),
            end("t", 5, "cancelled", None, 202),
        ];
        assert_eq!(ends(&s).await, expected, "{name}");
    }
}

/// A task that failed before schema number 2 has no time.
#[tokio::test]
async fn an_end_without_a_time_is_recorded_without_one() {
    for (place, s) in boards("reopen_no_time").await {
        s.insert_task("t", "x", 0).await.unwrap();
        place
            .sql(&["UPDATE tasks SET state = 'failed', updated_at = NULL".into()])
            .await;
        assert!(s.reopen_task("t", 0, 500).await.unwrap());
        assert_eq!(ends(&s).await, [TaskEnd::new("t", 0, "failed")]);
        assert_eq!(get(&s, "t").await.updated_at, Some(500), "{}", place.name());
    }
}

/// The row of a task can be deleted by hand, and a new task with its id starts at version 0
/// again.
#[tokio::test]
async fn a_record_left_by_a_deleted_task_does_not_stop_a_reopen() {
    for (place, s) in boards("reopen_left").await {
        s.insert_task("t", "x", 0).await.unwrap();
        assert!(s.cancel_task("t", 0, 100).await.unwrap());
        assert!(s.reopen_task("t", 1, 101).await.unwrap());
        place.sql(&["DELETE FROM tasks".into()]).await;
        s.insert_task("t", "x", 0).await.unwrap();
        assert!(s.cancel_task("t", 0, 200).await.unwrap());
        assert!(
            s.reopen_task("t", 1, 201).await.unwrap(),
            "{}",
            place.name()
        );
        assert_eq!(ends(&s).await, [end("t", 1, "cancelled", None, 200)]);
    }
}

#[tokio::test]
async fn after_a_reopen_the_old_holder_can_write_nothing() {
    for (place, s) in boards("reopen_holder").await {
        let name = place.name();
        s.insert_task("t", "x", 0).await.unwrap();
        finish(&s, "t", "ann", "failed").await;
        assert!(s.reopen_task("t", 1, 102).await.unwrap(), "{name}");
        old_holder_writes_nothing(&s, name).await;
        // Also while someone else, and then the same name, holds it again.
        assert!(s.claim_task_leased("t", "bob", 2, 103, 30).await.unwrap());
        old_holder_writes_nothing(&s, name).await;
        assert!(s.release_task("t", "bob", 3, 104).await.unwrap());
        assert!(s.claim_task_leased("t", "ann", 4, 105, 30).await.unwrap());
        old_holder_writes_nothing(&s, name).await;
    }
}

/// What `ann` would send with the claim at version 1, by a clock at which it was live.
async fn old_holder_writes_nothing(s: &Db, name: &str) {
    let before = s.snapshot().await.unwrap();
    let note = Note::new("n", 1, "ann", "k", "x");
    let writes = [
        s.renew_lease("t", "ann", 1, 110, 30).await,
        s.finish_task("t", "ann", 1, 110, "done").await,
        s.finish_task("t", "ann", 1, 110, "failed").await,
        s.release_task("t", "ann", 1, 110).await,
        s.insert_note_fenced(&note, "t", "ann", 1, 110).await,
    ];
    for (i, wrote) in writes.into_iter().enumerate() {
        assert!(!wrote.unwrap(), "{name} write {i}");
    }
    assert_eq!(s.snapshot().await.unwrap(), before, "{name}");
}

#[tokio::test]
async fn a_reopened_task_keeps_its_links_brief_notes_and_names() {
    for (place, s) in boards("reopen_keeps").await {
        let name = place.name();
        s.insert_task("a", "x", 0).await.unwrap();
        let mut new = NewTask::new("b", "x", "lead");
        new.blocked_by = vec!["a".into()];
        new.brief = Some("do this".into());
        new.repo = Some("web".into());
        new.assignee = Some("pc".into());
        s.create_task(&new, 1).await.unwrap();
        let mut behind = NewTask::new("c", "x", "lead");
        behind.blocked_by = vec!["b".into()];
        s.create_task(&behind, 1).await.unwrap();
        let note = Note::new("n", 1, "ann", "k", "x");
        s.insert_note_on_task(&note, "b", 2).await.unwrap();
        assert!(s.cancel_task("b", 0, 3).await.unwrap());
        let before = s.snapshot().await.unwrap();

        assert!(s.reopen_task("b", 1, 500).await.unwrap(), "{name}");
        let after = s.snapshot().await.unwrap();
        assert_eq!(after.links, before.links, "{name}");
        assert_eq!(after.notes, before.notes, "{name}");
        assert_eq!(after.tasks[1], reopened(&before.tasks[1]), "{name}");
        // Its own blocker is not done, so it waits, and so does the task behind it.
        assert_eq!(get(&s, "b").await.state, "waiting", "{name}");
        assert_eq!(get(&s, "c").await.blocked_by[0].state, "waiting", "{name}");
        match s.claim_task_leased("b", "pc", 2, 500, 30).await {
            Err(Error::Refused { code, .. }) => assert_eq!(code, "waiting", "{name}"),
            other => panic!("{name}: {other:?}"),
        }
        let repos = s.list_repos(500).await.unwrap();
        let repos: Vec<_> = repos.into_iter().map(|r| r.repo).collect();
        assert_eq!(repos, ["web"], "{name}");
    }
}

#[tokio::test]
async fn a_chain_goes_on_once_its_failed_first_task_is_reopened_and_done() {
    for (place, s) in boards("reopen_chain").await {
        let name = place.name();
        s.insert_task("a", "x", 0).await.unwrap();
        let mut new = NewTask::new("b", "x", "lead");
        new.blocked_by = vec!["a".into()];
        s.create_task(&new, 1).await.unwrap();
        finish(&s, "a", "ann", "failed").await;
        assert_eq!(get(&s, "b").await.state, "waiting", "{name}");
        assert!(s.reopen_task("a", 1, 102).await.unwrap(), "{name}");
        assert_eq!(get(&s, "b").await.state, "waiting", "{name}");
        finish(&s, "a", "bob", "done").await;
        finish(&s, "b", "bob", "done").await;
    }
}

async fn columns(place: &Place) -> Vec<(String, String, bool)> {
    let all = place.columns().await;
    all.into_iter()
        .map(|c| (c.table, c.name, c.is_text))
        .collect()
}

/// Number 6 adds the table of the records and keeps every row and column.
#[tokio::test]
async fn an_upgrade_from_number_5_keeps_every_row_and_can_reopen() {
    for place in Place::all("number_5") {
        let s = place.unmigrated().await;
        place.sql(&NUMBER_5.map(str::to_owned)).await;
        place
            .sql(&[
                "INSERT INTO tasks (id, title, state, version) VALUES ('t', 'x', 'cancelled', 4)"
                    .into(),
                "INSERT INTO repo_limits VALUES ('web', 2)".into(),
            ])
            .await;
        let before = columns(&place).await;
        for _ in 0..2 {
            s.migrate().await.unwrap();
        }
        let name = place.name();
        assert_eq!(SCHEMA_NUMBER, 7);
        let mut after = columns(&place).await;
        let added: Vec<_> = after
            .extract_if(.., |(table, ..)| table == "task_ends")
            .map(|(_, column, _)| column)
            .collect();
        after.retain(|(table, ..)| {
            !["failures", "failure_events", "lessons"].contains(&table.as_str())
        });
        assert_eq!(after, before, "{name}");
        assert_eq!(added, ["task", "version", "state", "owner", "ended_at"]);
        let board = s.snapshot().await.unwrap();
        assert_eq!(board.task_ends, [], "{name}");
        assert_eq!(board.repo_limits.len(), 1, "{name}");
        assert!(s.reopen_task("t", 4, 500).await.unwrap(), "{name}");
        assert_eq!(
            ends(&s).await,
            [TaskEnd::new("t", 4, "cancelled")],
            "{name}"
        );
    }
}

/// A board with a record for each kind of end, as it can come from a backup.
fn ended_board() -> Snapshot {
    let mut board = Snapshot::default();
    for (id, state) in [("done", "done"), ("failed", "failed")] {
        let mut t = Task::new(id, "x");
        (t.state, t.version, t.owner) = (state.into(), 2, Some("ann".into()));
        board.tasks.push(t);
    }
    board.task_ends = vec![
        end("é", 0, "cancelled", None, i64::MIN),
        end("failed", 1, "failed", Some("bob"), i64::MAX),
        TaskEnd::new("B", i64::MAX, "cancelled"),
    ];
    board
}

/// A failed task can be reopened and claimed again, so a restore gives it a new version, as
/// to every task that is not `done`.
#[tokio::test]
async fn a_restore_keeps_the_records_and_renumbers_a_failed_task() {
    for (place, s) in boards("reopen_restore").await {
        let name = place.name();
        s.restore(&ended_board(), 7).await.unwrap();
        let versions = [
            get(&s, "done").await.version,
            get(&s, "failed").await.version,
        ];
        assert_eq!(versions, [2, 7000], "{name}");
        let mut sorted = ended_board().task_ends;
        sorted.sort_by(|a, b| (&a.task, a.version).cmp(&(&b.task, b.version)));
        assert_eq!(ends(&s).await, sorted, "{name}");
        refused(&s, "failed", 2, name).await;
        assert!(s.reopen_task("failed", 7000, 500).await.unwrap(), "{name}");
    }
}

#[tokio::test]
async fn a_database_that_has_only_records_is_not_empty() {
    for (place, s) in boards("reopen_not_empty").await {
        let mut board = Snapshot::default();
        board.task_ends = vec![TaskEnd::new("t", 1, "failed")];
        s.restore(&board, 7).await.unwrap();
        let before = s.snapshot().await.unwrap();
        match s.restore(&Snapshot::default(), 8).await {
            Err(Error::Refused { code, message }) => {
                assert_eq!(code, "not_empty", "{}", place.name());
                assert!(
                    message.ends_with("0 tasks and 0 notes, and 1 task end"),
                    "{message}"
                );
            }
            other => panic!("{}: {other:?}", place.name()),
        }
        assert_eq!(ends(&s).await.len(), 1);
        assert_eq!(s.snapshot().await.unwrap(), before, "{}", place.name());
    }
}
