//! `Store::snapshot_rows` and `Store::restore_rows`: a board row by row, with the same result
//! as the whole of it at once. Each test runs on every database in `place`.

use std::collections::BTreeSet;
use std::sync::mpsc::channel;

use crewlog::{
    Error, Failure, FailureEvent, FailureFile, Lesson, Link, NewTask, Note, RepoLimit, RestoreRows,
    Snapshot, SnapshotRow, Store, Task, TaskEnd,
};

#[allow(dead_code)]
mod place;

use place::Place;
use sqlx::postgres::PgConnectOptions;
use sqlx::{AssertSqlSafe, ConnectOptions};

const NOW: i64 = 1_767_000_000;

/// Rows of every kind, in the order of a board: more tasks and notes than a store gives on
/// at once.
fn board() -> Snapshot {
    let mut board = Snapshot::default();
    for i in 0..40 {
        let mut task = Task::new(format!("t{i:02}"), "work");
        task.state = ["open", "done", "failed"][i % 3].into();
        task.version = 5;
        task.brief = (i % 4 == 0).then(|| "é \u{10ffff} \r\n".into());
        board.tasks.push(task);
        board
            .notes
            .push(Note::new(format!("n{i:02}"), 7, "ann", "handoff", "body"));
    }
    for (task, blocker) in [
        ("t00", "gone"),
        ("t03", "T"),
        ("t03", "t01"),
        ("t39", "t00"),
    ] {
        board.links.push(Link::new(task, blocker));
    }
    board.repo_limits.push(RepoLimit::new("Web", 0));
    board.repo_limits.push(RepoLimit::new("app", 2));
    board.task_ends.push(TaskEnd::new("t02", 2, "failed"));
    board.task_ends.push(TaskEnd::new("t02", 10, "cancelled"));
    let failure = |id: &str| Failure::new(id, "t02", 2, "test", "ann", 4, "broke");
    board.failures.extend([failure("F"), failure("f")]);
    let event = |id: &str, ts| FailureEvent::new(id, "f", ts, "rerun", "bob", "ok");
    board.failure_events.extend([event("z", 1), event("a", 2)]);
    let paths = vec!["a.rs".into()];
    board
        .lessons
        .push(Lesson::new("l", "f", "app", paths, "one\ntwo"));
    board
}

/// The rows of `board` in its own order, worked out here from the documented one.
fn rows_of(board: &Snapshot) -> Vec<SnapshotRow> {
    let blockers = |id: &str| {
        let of_task = board.links.iter().filter(|l| l.task == id);
        of_task.map(|l| l.blocker.clone()).collect()
    };
    let mut rows: Vec<_> = (board.tasks.iter().cloned())
        .map(|task| SnapshotRow::Task {
            blocked_by: blockers(&task.id),
            task,
        })
        .collect();
    rows.extend(board.notes.iter().cloned().map(SnapshotRow::Note));
    rows.extend(
        board
            .repo_limits
            .iter()
            .cloned()
            .map(SnapshotRow::RepoLimit),
    );
    rows.extend(board.task_ends.iter().cloned().map(SnapshotRow::TaskEnd));
    rows.extend(board.failures.iter().cloned().map(SnapshotRow::Failure));
    let events = board.failure_events.iter().cloned();
    rows.extend(events.map(SnapshotRow::FailureEvent));
    rows.extend(board.lessons.iter().cloned().map(SnapshotRow::Lesson));
    rows
}

/// Gives the rows of one pass after the other, and those of the last again and again.
struct Passes {
    passes: Vec<Vec<Result<SnapshotRow, String>>>,
    pass: usize,
    row: usize,
}

impl Passes {
    fn new(passes: Vec<Vec<Result<SnapshotRow, String>>>) -> Self {
        // A pass starts with `rewind`.
        let (pass, row) = (usize::MAX, 0);
        Self { passes, pass, row }
    }

    fn all(rows: &[SnapshotRow]) -> Self {
        Self::new(vec![good(rows)])
    }
}

impl RestoreRows for Passes {
    fn next_row(&mut self) -> Result<Option<SnapshotRow>, String> {
        self.row += 1;
        let pass = &self.passes[self.pass.min(self.passes.len() - 1)];
        pass.get(self.row - 1).cloned().transpose()
    }

    fn rewind(&mut self) -> Result<(), String> {
        self.pass = self.pass.wrapping_add(1);
        self.row = 0;
        Ok(())
    }
}

fn good(rows: &[SnapshotRow]) -> Vec<Result<SnapshotRow, String>> {
    rows.iter().cloned().map(Ok).collect()
}

async fn read_rows(s: &impl Store) -> Vec<SnapshotRow> {
    let (given, taken) = channel();
    let take = move |row| {
        given.send(row).unwrap();
        Ok(())
    };
    s.snapshot_rows(take).await.unwrap();
    taken.try_iter().collect()
}

#[tokio::test]
async fn the_rows_of_a_board_are_those_of_its_snapshot_in_order() {
    for place in Place::all("rows") {
        let s = place.store().await;
        assert_eq!(read_rows(&s).await, [], "{}", place.name());

        let mut with_leftover = board();
        with_leftover.links.push(Link::new("gone", "t00"));
        s.restore(&with_leftover, NOW).await.unwrap();
        let snapshot = s.snapshot().await.unwrap();
        assert_eq!(snapshot.links.len(), 5);
        assert_eq!(read_rows(&s).await, rows_of(&snapshot), "{}", place.name());
    }
}

/// The order of a failure event is that of its failure, time and every other field.
#[tokio::test]
async fn failure_events_keep_the_order_of_a_board() {
    let event = |what: &str, author: &str, result: &str, id: &str| {
        SnapshotRow::FailureEvent(FailureEvent::new(id, "f", 7, what, author, result))
    };
    let rows = vec![
        event("parked", "a", "a", "z"),
        event("parked", "a", "b", "y"),
        event("parked", "b", "a", "x"),
        event("proof", "a", "a", "w"),
    ];
    for place in Place::all("events_order") {
        let s = place.unmigrated().await;
        s.restore_rows(&mut Passes::all(&rows), NOW).await.unwrap();
        assert_eq!(read_rows(&s).await, rows, "{}", place.name());
    }
    let mut backwards = rows;
    backwards.reverse();
    for place in Place::all("events_order_refused") {
        let s = place.unmigrated().await;
        let result = s.restore_rows(&mut Passes::all(&backwards), NOW).await;
        assert!(
            matches!(&result, Err(Error::Refused { code, message })
                if code == "invalid" && message.contains("order")),
            "{}: {result:?}",
            place.name()
        );
    }
}

/// Failure events tie on time, what, author and result, and still keep their failure and id.
#[tokio::test]
async fn failure_events_keep_the_order_of_their_failure_and_id() {
    let event = |id: &str, failure: &str| {
        SnapshotRow::FailureEvent(FailureEvent::new(id, failure, 7, "rerun", "bob", "ok"))
    };
    let cases = [
        vec![event("z", "a"), event("a", "b")],
        vec![event("a", "f"), event("b", "f")],
    ];
    for (i, rows) in cases.into_iter().enumerate() {
        for place in Place::all(&format!("events_fields_{i}")) {
            let s = place.unmigrated().await;
            s.restore_rows(&mut Passes::all(&rows), NOW).await.unwrap();
            assert_eq!(read_rows(&s).await, rows, "{}", place.name());
        }
        let mut backwards = rows;
        backwards.reverse();
        for place in Place::all(&format!("events_fields_refused_{i}")) {
            let s = place.unmigrated().await;
            let result = s.restore_rows(&mut Passes::all(&backwards), NOW).await;
            assert!(
                matches!(&result, Err(Error::Refused { code, message })
                    if code == "invalid" && message.contains("order")),
                "{}: {result:?}",
                place.name()
            );
        }
    }
}

/// Events that tie on every field but their id are read in id order, even when inserted
/// in the other order.
#[tokio::test]
async fn failure_events_that_tie_on_every_other_field_are_read_in_id_order() {
    let event = |id: &str| FailureEvent::new(id, "f", 7, "rerun", "bob", "ok");
    let events: Vec<_> = ["a", "b", "c"].into_iter().map(event).collect();
    let rows: Vec<_> = events
        .iter()
        .cloned()
        .map(SnapshotRow::FailureEvent)
        .collect();
    for place in Place::all("events_tie_id") {
        let s = place.store().await;
        s.insert_task("t", "work", 1).await.unwrap();
        s.insert_failure(&Failure::new("f", "t", 1, "test", "ann", 1, "x"))
            .await
            .unwrap();
        for id in ["c", "b", "a"] {
            s.insert_failure_event(&event(id)).await.unwrap();
        }
        assert_eq!(
            s.snapshot().await.unwrap().failure_events,
            events,
            "{}",
            place.name()
        );
        let read: Vec<_> = read_rows(&s)
            .await
            .into_iter()
            .filter(|row| matches!(row, SnapshotRow::FailureEvent(_)))
            .collect();
        assert_eq!(read, rows, "{}", place.name());
    }
}

#[tokio::test]
async fn lessons_keep_the_order_of_a_board() {
    let lesson = |id: &str| SnapshotRow::Lesson(Lesson::new(id, "f", "web", vec![], "x"));
    let rows = vec![lesson("a"), lesson("b")];
    for place in Place::all("lessons_order") {
        let s = place.unmigrated().await;
        s.restore_rows(&mut Passes::all(&rows), NOW).await.unwrap();
        assert_eq!(read_rows(&s).await, rows, "{}", place.name());
    }
    let mut backwards = rows;
    backwards.reverse();
    for place in Place::all("lessons_order_refused") {
        let s = place.unmigrated().await;
        let result = s.restore_rows(&mut Passes::all(&backwards), NOW).await;
        assert!(
            matches!(&result, Err(Error::Refused { code, message })
                if code == "invalid" && message.contains("order")),
            "{}: {result:?}",
            place.name()
        );
    }
}

#[tokio::test]
async fn rows_are_restored_as_a_whole_board_is() {
    let mut rows = rows_of(&board());
    let SnapshotRow::Task { blocked_by, .. } = &mut rows[3] else {
        panic!("{:?}", rows[3]);
    };
    // The order of the blockers says nothing, so none is refused.
    blocked_by.reverse();
    for (place, whole) in Place::all("by_row").iter().zip(Place::all("whole")) {
        let (s, whole) = (place.unmigrated().await, whole.unmigrated().await);
        s.restore_rows(&mut Passes::all(&rows), NOW).await.unwrap();
        whole.restore(&board(), NOW).await.unwrap();
        let expected = whole.snapshot().await.unwrap();
        assert_eq!(s.snapshot().await.unwrap(), expected, "{}", place.name());
        s.insert_task("next", "x", NOW).await.unwrap();
    }
}

/// Fills every table and every column through the calls that a server makes: failures that the
/// store records itself (ADR 0190), and a failure, an event and a lesson that a client sends.
async fn work_on_a_board(s: &impl Store) {
    s.set_repo_limit("web", Some(9)).await.unwrap();
    s.insert_task("blocker", "x", 1).await.unwrap();
    let mut new = NewTask::new("held", "work", "lead");
    new.brief = Some("in full".into());
    (new.repo, new.assignee) = (Some("web".into()), Some("ann".into()));
    s.create_task(&new, 1).await.unwrap();
    let mut new = NewTask::new("linked", "work", "lead");
    new.blocked_by = vec!["blocker".into()];
    s.create_task(&new, 1).await.unwrap();
    for id in ["failed", "taken", "assigned", "cancelled"] {
        s.insert_task(id, "work", 1).await.unwrap();
        assert!(s.claim_task_leased(id, "ann", 0, 10, 30).await.unwrap());
    }
    assert!(s.claim_task_leased("held", "ann", 0, 10, 30).await.unwrap());
    assert!(
        s.finish_task("failed", "ann", 1, 20, "failed")
            .await
            .unwrap()
    );
    assert!(s.reopen_task("failed", 1, 21).await.unwrap());
    assert!(s.reclaim_expired("taken", "bob", 1, 40, 30).await.unwrap());
    assert!(s.assign_task("assigned", None, 1, 40).await.unwrap());
    assert!(s.cancel_task("cancelled", 1, 40).await.unwrap());

    let mut failure = Failure::new("sent", "failed", 1, "test", "ann", 50, "why");
    failure.start_commit = "abc".into();
    failure.fingerprint = "beef".into();
    failure.files.push(FailureFile::new("a.rs", "h", 3));
    let earlier = s.list_failures().await.unwrap().swap_remove(0);
    failure.parent = Some(earlier.id);
    s.insert_failure(&failure).await.unwrap();
    let event = FailureEvent::new("e", "sent", 51, "solved", "bob", "ok");
    s.insert_failure_event(&event).await.unwrap();
    let mut lesson = Lesson::new("l", "sent", "web", vec!["a.rs".into()], "look");
    lesson.test = Some("a_test".into());
    s.insert_lesson(&lesson).await.unwrap();
    assert!(s.count_lesson_shown("l").await.unwrap());
    assert!(s.count_lesson_shown("l").await.unwrap());
    assert!(s.count_lesson_failed_after("l").await.unwrap());
    let note = Note::new("n", 5, "ann", "handoff", "body");
    s.insert_note_on_task(&note, "held", 52).await.unwrap();
}

/// The tables whose rows are in `rows`, and each of their columns that has a value of its own
/// in one of them, as `table.column`. The links are the blockers of the tasks.
fn columns_with_a_value(rows: &[SnapshotRow]) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for row in rows {
        let (table, shown) = match row {
            SnapshotRow::Task { task, blocked_by } => {
                if !blocked_by.is_empty() {
                    found.extend(["task_blockers.task", "task_blockers.blocker"].map(String::from));
                }
                ("tasks", format!("{task:#?}"))
            }
            SnapshotRow::Note(n) => ("notes", format!("{n:#?}")),
            SnapshotRow::RepoLimit(l) => ("repo_limits", format!("{l:#?}")),
            SnapshotRow::TaskEnd(e) => ("task_ends", format!("{e:#?}")),
            SnapshotRow::Failure(f) => ("failures", format!("{f:#?}")),
            SnapshotRow::FailureEvent(e) => ("failure_events", format!("{e:#?}")),
            SnapshotRow::Lesson(l) => ("lessons", format!("{l:#?}")),
            other => panic!("a kind of row that this test does not know: {other:?}"),
        };
        let fields = shown.lines().filter_map(|line| {
            // Deeper lines are parts of a field.
            let (name, value) = line.strip_prefix("    ")?.split_once(": ")?;
            let empty = ["None,", "\"\",", "0,", "[],"].contains(&value);
            (!name.starts_with(' ') && !empty).then(|| format!("{table}.{name}"))
        });
        found.extend(fields);
    }
    found
}

/// A table or a column that the rows of a backup leave out fails here, since the names come
/// from the database itself.
#[tokio::test]
async fn whatever_a_server_stores_comes_back_row_by_row_in_any_database() {
    for from in Place::all("worked_on") {
        let source = from.store().await;
        work_on_a_board(&source).await;
        let mut rows = read_rows(&source).await;

        let columns = from.columns().await.into_iter();
        let columns: BTreeSet<_> = columns
            .filter(|c| c.table != "schema_version")
            .map(|c| format!("{}.{}", c.table, c.name))
            .collect();
        assert_eq!(columns_with_a_value(&rows), columns, "{}", from.name());
        let kinds: BTreeSet<_> = (rows.iter())
            .filter_map(|row| match row {
                SnapshotRow::Failure(f) => {
                    Some((f.task.as_str(), f.kind.as_str(), f.author.as_str(), f.ts))
                }
                _ => None,
            })
            .collect();
        let expected = [
            ("assigned", "lapsed", "ann", 40),
            ("cancelled", "lapsed", "ann", 40),
            ("failed", "failed", "ann", 20),
            ("failed", "test", "ann", 50),
            ("taken", "lapsed", "ann", 40),
        ];
        assert_eq!(kinds, expected.into(), "{}", from.name());

        let given = rows.clone();
        for row in &mut rows {
            if let SnapshotRow::Task { task, .. } = row {
                task.version = NOW * 1000;
            }
        }
        for to in Place::all("worked_on_again") {
            let s = to.unmigrated().await;
            s.restore_rows(&mut Passes::all(&given), NOW).await.unwrap();
            let which = format!("{} to {}", from.name(), to.name());
            assert_eq!(read_rows(&s).await, rows, "{which}");
            // The next failure of a task whose earlier ones came back is one more.
            let version = NOW * 1000;
            let claimed = s.claim_task_leased("failed", "cy", version, NOW, 30).await;
            assert!(claimed.unwrap(), "{which}");
            let ended = s
                .finish_task("failed", "cy", version + 1, NOW, "failed")
                .await;
            assert!(ended.unwrap(), "{which}");
            assert_eq!(s.list_failures().await.unwrap().len(), 6, "{which}");
        }
    }
}

#[tokio::test]
async fn a_source_that_fails_or_changes_at_any_pass_leaves_nothing_behind() {
    let rows = rows_of(&board());
    let good = good(&rows);
    let ends = |at: usize| {
        let mut rows = good[..at].to_vec();
        rows.push(Err("cut off".into()));
        rows
    };
    let mut changed = good.clone();
    changed[45] = Ok(SnapshotRow::Note(Note::new(
        "n05", 7, "ann", "handoff", "?",
    )));
    let mut last_changed = good.clone();
    let mut lesson = board().lessons.remove(0);
    lesson.text = "other".into();
    *last_changed.last_mut().unwrap() = Ok(SnapshotRow::Lesson(lesson));
    let mut longer = good.clone();
    let mut lesson = board().lessons.remove(0);
    lesson.id = "m".into();
    longer.push(Ok(SnapshotRow::Lesson(lesson)));
    let shorter = good[..good.len() - 1].to_vec();

    let again = "as they were written";
    for place in Place::all("faults") {
        let s = place.unmigrated().await;
        for at in [0, 1, 50, good.len()] {
            let mut source = Passes::new(vec![ends(at)]);
            let error = s.restore_rows(&mut source, NOW).await.unwrap_err();
            assert!(error.to_string().contains("cut off"), "{error}");
        }
        let made = place.columns().await;
        assert!(made.is_empty(), "{}: tables were made", place.name());

        for (what, passes, says) in [
            ("write", vec![good.clone(), ends(0)], "cut off"),
            ("write", vec![good.clone(), ends(50)], "cut off"),
            ("write", vec![good.clone(), ends(good.len())], "cut off"),
            (
                "compare",
                vec![good.clone(), good.clone(), ends(0)],
                "cut off",
            ),
            (
                "compare",
                vec![good.clone(), good.clone(), ends(good.len())],
                "cut off",
            ),
            (
                "changed",
                vec![good.clone(), changed.clone(), good.clone()],
                again,
            ),
            (
                "last",
                vec![good.clone(), good.clone(), last_changed.clone()],
                again,
            ),
            (
                "longer",
                vec![good.clone(), good.clone(), longer.clone()],
                again,
            ),
            (
                "shorter",
                vec![good.clone(), good.clone(), shorter.clone()],
                again,
            ),
        ] {
            let mut source = Passes::new(passes);
            let error = s.restore_rows(&mut source, NOW).await.unwrap_err();
            assert!(
                error.to_string().contains(says),
                "{}, {what}: {error}",
                place.name()
            );
            let left = s.snapshot().await.unwrap();
            assert_eq!(left, Snapshot::default(), "{}, {what}", place.name());
        }
        s.restore_rows(&mut Passes::all(&rows), NOW).await.unwrap();
    }
}

/// The checks of `restore`, which come before anything is made.
#[tokio::test]
async fn rows_that_cannot_be_restored_are_refused_before_anything_is_made() {
    let mut waiting = Task::new("t", "work");
    waiting.state = "waiting".into();
    let waiting = SnapshotRow::Task {
        task: waiting,
        blocked_by: Vec::new(),
    };
    let note = |id: &str, ts| SnapshotRow::Note(Note::new(id, ts, "ann", "k", "b"));
    let below = SnapshotRow::RepoLimit(RepoLimit::new("app", -1));
    let bad_failure = SnapshotRow::Failure(Failure::new("f", "t", -1, "test", "ann", 1, "broke"));
    let bad_event = SnapshotRow::FailureEvent(FailureEvent::new("e", "f", 1, "bogus", "ann", "ok"));
    let mut lesson = Lesson::new("l", "f", "web", vec![], "look");
    lesson.state = "bogus".into();
    let bad_lesson = SnapshotRow::Lesson(lesson);
    let task = rows_of(&board()).remove(0);
    for place in Place::all("refused") {
        let s = place.unmigrated().await;
        for (rows, says) in [
            (vec![waiting.clone()], "`waiting`"),
            (vec![note("a", 1), below.clone()], "must be 0 or more"),
            (vec![note("b", 1), note("a", 1)], "order"),
            (vec![note("a", 2), note("b", 1)], "order"),
            (vec![note("a", 1), task.clone()], "order"),
            (
                vec![bad_failure.clone()],
                "`claim_version` must be 0 or more",
            ),
            (vec![bad_event.clone()], "`what` must be one of"),
            (vec![bad_lesson.clone()], "`state` must be one of"),
            (
                vec![
                    SnapshotRow::Task {
                        task: Task::new("b", "work"),
                        blocked_by: vec![],
                    },
                    SnapshotRow::Task {
                        task: Task::new("a", "work"),
                        blocked_by: vec![],
                    },
                ],
                "order",
            ),
            (
                vec![
                    SnapshotRow::RepoLimit(RepoLimit::new("web", 1)),
                    SnapshotRow::RepoLimit(RepoLimit::new("app", 1)),
                ],
                "order",
            ),
            (
                vec![
                    SnapshotRow::TaskEnd(TaskEnd::new("t", 2, "failed")),
                    SnapshotRow::TaskEnd(TaskEnd::new("t", 1, "cancelled")),
                ],
                "order",
            ),
            (
                vec![
                    SnapshotRow::Failure(Failure::new("b", "t", 1, "test", "ann", 1, "x")),
                    SnapshotRow::Failure(Failure::new("a", "t", 1, "test", "ann", 1, "x")),
                ],
                "order",
            ),
            (
                vec![SnapshotRow::Failure(Failure::new(
                    "f",
                    "t",
                    1,
                    "test",
                    "ann",
                    1,
                    "x".repeat(1025),
                ))],
                "`summary` must be at most 1024 bytes",
            ),
            (
                vec![SnapshotRow::FailureEvent(FailureEvent::new(
                    "e", "f", 1, "done", "ann", "",
                ))],
                "`what` must be one of",
            ),
            (
                vec![SnapshotRow::Lesson(Lesson::new(
                    "l",
                    "f",
                    "r",
                    vec![],
                    "a\nb\nc\nd\ne\nf",
                ))],
                "`text` must have at most 5 lines",
            ),
        ] {
            let result = s.restore_rows(&mut Passes::all(&rows), NOW).await;
            assert!(
                matches!(&result, Err(Error::Refused { code, message })
                    if code == "invalid" && message.contains(says)),
                "{}, {says}: {result:?}",
                place.name()
            );
        }
        assert!(place.columns().await.is_empty(), "{}", place.name());
    }
}

#[tokio::test]
async fn a_database_with_rows_refuses_other_rows_and_does_not_change() {
    for place in Place::all("full") {
        let s = place.store().await;
        s.insert_task("mine", "x", NOW).await.unwrap();
        let before = s.snapshot().await.unwrap();
        let rows = rows_of(&board());
        let result = s.restore_rows(&mut Passes::all(&rows), NOW).await;
        assert!(
            matches!(&result, Err(Error::Refused { code, .. }) if code == "not_empty"),
            "{}: {result:?}",
            place.name()
        );
        assert_eq!(s.snapshot().await.unwrap(), before, "{}", place.name());
    }
}

/// As `a_restore_that_reads_back_other_rows_keeps_nothing` in `restore.rs`: Postgres changes
/// the rows with a trigger, and Turso returns ids in another order.
#[tokio::test]
async fn rows_that_the_database_does_not_return_as_given_are_not_kept() {
    for what in ["notes", "failures", "failure_events", "lessons"] {
        for place in Place::all(&format!("other_rows_{what}")) {
            let s = place.unmigrated().await;
            let rows = match what {
                "notes" => ["B", "a"]
                    .map(|id| SnapshotRow::Note(Note::new(id, 1, "ann", "k", "b")))
                    .to_vec(),
                "failures" => ["B", "a"]
                    .map(|id| {
                        SnapshotRow::Failure(Failure::new(id, "t", 1, "test", "ann", 1, "broke"))
                    })
                    .to_vec(),
                "failure_events" => [("1", "B"), ("2", "a")]
                    .map(|(id, failure)| {
                        SnapshotRow::FailureEvent(FailureEvent::new(
                            id, failure, 1, "rerun", "ann", "ok",
                        ))
                    })
                    .to_vec(),
                "lessons" => ["B", "a"]
                    .map(|id| SnapshotRow::Lesson(Lesson::new(id, "f", "web", vec![], "text")))
                    .to_vec(),
                _ => unreachable!(),
            };
            match &place {
                Place::Turso { .. } => {
                    let table = match what {
                        "notes" => {
                            "CREATE TABLE notes (id TEXT COLLATE NOCASE PRIMARY KEY,
                            ts INTEGER NOT NULL, author TEXT NOT NULL, kind TEXT NOT NULL,
                            body TEXT NOT NULL)"
                        }
                        "failures" => {
                            "CREATE TABLE failures (id TEXT COLLATE NOCASE PRIMARY KEY,
                            task TEXT NOT NULL, claim_version INTEGER NOT NULL, kind TEXT NOT NULL,
                            author TEXT NOT NULL, ts INTEGER NOT NULL, start_commit TEXT NOT NULL,
                            fingerprint TEXT NOT NULL, summary TEXT NOT NULL, files TEXT NOT NULL,
                            parent TEXT)"
                        }
                        "failure_events" => {
                            "CREATE TABLE failure_events (id TEXT PRIMARY KEY,
                            failure TEXT NOT NULL COLLATE NOCASE, ts INTEGER NOT NULL,
                            what TEXT NOT NULL, author TEXT NOT NULL, result TEXT NOT NULL)"
                        }
                        "lessons" => {
                            "CREATE TABLE lessons (id TEXT COLLATE NOCASE PRIMARY KEY,
                            failure TEXT NOT NULL, repo TEXT NOT NULL, paths TEXT NOT NULL,
                            text TEXT NOT NULL, state TEXT NOT NULL, times_shown INTEGER NOT NULL,
                            times_failed_after INTEGER NOT NULL, test TEXT)"
                        }
                        _ => unreachable!(),
                    };
                    place.sql(&[table.into()]).await;
                }
                Place::Postgres { .. } => {
                    s.migrate().await.unwrap();
                    let column = match what {
                        "notes" => "body",
                        "failures" => "summary",
                        "failure_events" => "result",
                        "lessons" => "text",
                        _ => unreachable!(),
                    };
                    place
                        .sql(&[
                            format!(
                                "CREATE FUNCTION change() RETURNS trigger LANGUAGE plpgsql AS
                                 $$ BEGIN NEW.{column} := 'other'; RETURN NEW; END $$"
                            ),
                            format!(
                                "CREATE TRIGGER change BEFORE INSERT ON {what}
                                 FOR EACH ROW EXECUTE FUNCTION change()"
                            ),
                        ])
                        .await;
                }
            }
            let result = s.restore_rows(&mut Passes::all(&rows), NOW).await;
            assert!(
                matches!(&result, Err(Error::Backend(e)) if e.contains("as they were written")),
                "{what}, {}: {result:?}",
                place.name()
            );
            assert_eq!(
                s.snapshot().await.unwrap(),
                Snapshot::default(),
                "{what}, {}",
                place.name()
            );
        }
    }
}

/// An error of the taker comes back as it is, and the store works on: neither a connection
/// nor a turn is lost, however often it happens.
#[tokio::test]
async fn a_taker_that_gives_an_error_ends_the_read() {
    for place in Place::all("taker") {
        let s = place.store().await;
        s.restore(&board(), NOW).await.unwrap();
        for _ in 0..10 {
            let (given, taken) = channel();
            let take = move |row| {
                given.send(row).unwrap();
                Err(Error::Config("no more".into()))
            };
            let result = s.snapshot_rows(take).await;
            assert!(
                matches!(&result, Err(Error::Config(e)) if e == "no more"),
                "{}: {result:?}",
                place.name()
            );
            assert_eq!(taken.try_iter().count(), 1, "{}", place.name());
        }
        s.insert_task("next", "x", NOW).await.unwrap();
        assert_eq!(read_rows(&s).await.len(), rows_of(&board()).len() + 1);
    }
}

#[tokio::test]
async fn a_database_from_another_version_gives_no_rows() {
    for place in Place::all("number") {
        let s = place.store().await;
        place
            .sql(&["UPDATE schema_version SET version = version + 1".into()])
            .await;
        let result = s.snapshot_rows(|row| panic!("{row:?}")).await;
        assert!(
            matches!(result, Err(Error::Unsupported(_))),
            "{}: {result:?}",
            place.name()
        );
    }
}

/// A task deleted by hand can leave links behind. They belong to no row, wherever their ids
/// sort, and every other task keeps its own.
#[tokio::test]
async fn a_link_without_a_task_goes_with_no_row() {
    for place in Place::all("loose") {
        let s = place.store().await;
        let mut expected = board();
        expected
            .tasks
            .iter_mut()
            .for_each(|t| t.version = NOW * 1000);
        let mut with_loose = board();
        for task in ["", "t00a", "t03 ", "zz"] {
            with_loose.links.push(Link::new(task, "t00"));
        }
        s.restore(&with_loose, NOW).await.unwrap();
        let mut rows = read_rows(&s).await;
        for row in &mut rows {
            if let SnapshotRow::Task { task, .. } = row {
                task.version = NOW * 1000;
            }
        }
        assert_eq!(rows, rows_of(&expected), "{}", place.name());
    }
}

/// Such a database gives the ids in the order of its own bytes, so U+0402 comes before U+00AB.
#[tokio::test]
async fn tasks_keep_their_blockers_in_a_database_with_another_encoding() {
    for place in Place::all("encoding") {
        let Place::Postgres { url, schema } = &place else {
            continue;
        };
        let mut admin = place::pg_connection(url, "public").await;
        let create =
            format!("CREATE DATABASE {schema} ENCODING 'WIN1251' LOCALE 'C' TEMPLATE template0");
        sqlx::query(AssertSqlSafe(create))
            .execute(&mut admin)
            .await
            .unwrap();
        let options: PgConnectOptions = url.parse().unwrap();
        let other = Place::Postgres {
            url: options.database(schema).to_url_lossy().to_string(),
            schema: "public".into(),
        };
        let s = other.store().await;
        for id in ["base", "\u{402}", "\u{ab}", "\u{410}"] {
            s.insert_task(id, "x", NOW).await.unwrap();
        }
        let link = |id| format!("INSERT INTO task_blockers VALUES ('{id}', 'base')");
        other.sql(&["\u{ab}", "\u{410}"].map(link)).await;
        let rows = read_rows(&s).await;
        drop(s);
        sqlx::query(AssertSqlSafe(format!(
            "DROP DATABASE {schema} WITH (FORCE)"
        )))
        .execute(&mut admin)
        .await
        .unwrap();

        let blockers: Vec<_> = (rows.iter())
            .map(|row| match row {
                SnapshotRow::Task { task, blocked_by } => (task.id.as_str(), blocked_by.concat()),
                other => panic!("{other:?}"),
            })
            .collect();
        let expected = [
            ("base", ""),
            ("\u{402}", ""),
            ("\u{ab}", "base"),
            ("\u{410}", "base"),
        ];
        assert_eq!(blockers, expected.map(|(id, on)| (id, on.to_owned())));
    }
}

/// A source that turns a row invalid after the check before the database is touched must
/// still be refused, not written.
#[tokio::test]
async fn a_row_that_turns_invalid_after_the_check_keeps_nothing() {
    for place in Place::all("turn_invalid") {
        let s = place.unmigrated().await;
        let valid = SnapshotRow::Task {
            task: Task::new("t", "x"),
            blocked_by: vec![],
        };
        let mut waiting = Task::new("t", "x");
        waiting.state = "waiting".into();
        let invalid = SnapshotRow::Task {
            task: waiting,
            blocked_by: vec![],
        };
        let passes = vec![
            good(&[valid]),
            good(std::slice::from_ref(&invalid)),
            good(&[invalid]),
        ];
        let result = s.restore_rows(&mut Passes::new(passes), NOW).await;
        assert!(
            matches!(&result, Err(Error::Refused { code, message })
                if code == "invalid" && message.contains("`waiting`")),
            "{}: {result:?}",
            place.name()
        );
        assert_eq!(
            s.snapshot().await.unwrap(),
            Snapshot::default(),
            "{}",
            place.name()
        );
    }
}
