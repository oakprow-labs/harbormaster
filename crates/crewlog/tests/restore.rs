//! `Store::restore`: a board comes back whole in an empty database or not at all, and no
//! claim from before it still counts. Each test runs on every database in `place`. The rules
//! on which database takes a board run for `Store::restore_rows` too.

use std::time::{Duration, Instant};

use crewlog::{
    Error, Failure, FailureEvent, Lesson, Link, NewTask, Note, PgStore, RepoLimit, RestoreRows,
    SCHEMA_NUMBER, Snapshot, SnapshotRow, Store, Task, TaskEnd,
};

mod place;

use place::Place;

/// The time of the restore, in Unix seconds, and the number it gives each task that is not
/// `done`.
const NOW: i64 = 1_767_000_000;
const RAISED: i64 = 1_767_000_000_000;

fn text(v: &str) -> Option<String> {
    Some(v.to_owned())
}

/// Every column with and without a value, and text that is easily damaged on the way.
fn odd_board() -> Snapshot {
    let mut full = Task::new("full", "tab\there, \"quotes\", 'single', \\n and $1 ?1");
    full.state = "claimed".into();
    full.owner = text("ann");
    full.version = 3;
    full.lease_until = Some(NOW + 60);
    full.repo = text("org/app");
    full.assignee = text("pc");
    full.created_by = text("");
    full.created_at = Some(0);
    full.updated_at = Some(-1);
    full.brief = text("Run it.\r\nThen fix it.\u{1}\u{7f}\u{2028}");
    let mut done = Task::new("Done", "é \u{10ffff} 日本語");
    done.state = "done".into();
    done.owner = text("ann");
    done.version = 7;
    let mut failed = Task::new("", "");
    failed.state = "failed".into();
    failed.version = 4;
    failed.created_at = Some(i64::MIN);
    failed.updated_at = Some(i64::MAX);

    let mut under_claim = Note::new("n1", i64::MAX, "ann", "observation", "a\\b\r\n");
    under_claim.task = text("full");
    under_claim.received_at = Some(NOW);
    let mut board = Snapshot::default();
    board
        .tasks
        .extend([full, Task::new("é", "open"), done, failed]);
    board.notes.extend([
        under_claim,
        Note::new("é", 5, "", "", ""),
        Note::new("B", 5, "bob", "decision", "long ".repeat(5_000)),
        Note::new("a", i64::MIN, "bob", "decision", "x"),
    ]);
    board.repo_limits.extend([
        RepoLimit::new("org/app", 2),
        RepoLimit::new("é", 0),
        RepoLimit::new("Web", i64::MAX),
    ]);
    // The last two are what a task that was deleted by hand can leave.
    board.links.extend([
        Link::new("é", "full"),
        Link::new("full", ""),
        Link::new("é", "Done"),
        Link::new("Gone", "é"),
        Link::new("", "gone"),
    ]);
    board
}

/// `board` as a restore at `NOW` leaves it: in the order of a snapshot, and with a new
/// number on each task that is not done.
fn restored(mut board: Snapshot) -> Snapshot {
    for t in &mut board.tasks {
        if t.state != "done" {
            t.version = RAISED;
        }
    }
    sorted(board)
}

/// `board` in the order of a snapshot.
fn sorted(mut board: Snapshot) -> Snapshot {
    board.tasks.sort_by(|a, b| a.id.cmp(&b.id));
    board
        .notes
        .sort_by(|a, b| (a.ts, &a.id).cmp(&(b.ts, &b.id)));
    board.repo_limits.sort_by(|a, b| a.repo.cmp(&b.repo));
    board
        .links
        .sort_by(|a, b| (&a.task, &a.blocker).cmp(&(&b.task, &b.blocker)));
    board
}

/// The two ways into a database: a whole board, and row by row as `harbormaster restore`
/// takes it.
#[derive(Clone, Copy, Debug)]
enum Way {
    Whole,
    Rows,
}

const WAYS: [Way; 2] = [Way::Whole, Way::Rows];

/// The tasks, notes and limits of a board. A link goes with its task, so one without a task
/// is left out.
struct Rows {
    rows: Vec<SnapshotRow>,
    next: usize,
}

impl Rows {
    fn of(board: &Snapshot) -> Self {
        let board = sorted(board.clone());
        let links = &board.links;
        let tasks = board.tasks.iter().cloned().map(|task| SnapshotRow::Task {
            blocked_by: (links.iter().filter(|l| l.task == task.id))
                .map(|l| l.blocker.clone())
                .collect(),
            task,
        });
        let notes = board.notes.iter().cloned().map(SnapshotRow::Note);
        let limits = board.repo_limits.iter().cloned();
        let rows = tasks.chain(notes).chain(limits.map(SnapshotRow::RepoLimit));
        Self {
            rows: rows.collect(),
            next: 0,
        }
    }
}

impl RestoreRows for Rows {
    fn next_row(&mut self) -> Result<Option<SnapshotRow>, String> {
        self.next += 1;
        Ok(self.rows.get(self.next - 1).cloned())
    }

    fn rewind(&mut self) -> Result<(), String> {
        self.next = 0;
        Ok(())
    }
}

/// Restores `odd_board` into `s` in the way of `way`.
async fn restore_odd(way: Way, s: &impl Store) -> Result<(), Error> {
    match way {
        Way::Whole => s.restore(&odd_board(), NOW).await,
        Way::Rows => s.restore_rows(&mut Rows::of(&odd_board()), NOW).await,
    }
}

/// What `restore_odd` leaves in an empty database.
fn odd_restored(way: Way) -> Snapshot {
    let mut board = odd_board();
    if matches!(way, Way::Rows) {
        let tasks = &board.tasks;
        board.links.retain(|l| tasks.iter().any(|t| t.id == l.task));
    }
    restored(board)
}

fn assert_not_empty(result: Result<(), Error>, says: &str, place: &Place) {
    match result {
        Err(Error::Refused { code, message }) => {
            assert_eq!(code, "not_empty", "{}", place.name());
            assert!(message.contains(says), "{}: {message}", place.name());
        }
        other => panic!("{}: {other:?}", place.name()),
    }
}

#[tokio::test]
async fn every_field_comes_back_from_any_database_in_any_other() {
    let expected = restored(odd_board());
    for from in Place::all("from") {
        let source = from.store().await;
        source.restore(&odd_board(), NOW).await.unwrap();
        let taken = source.snapshot().await.unwrap();
        assert_eq!(taken, expected, "into {}", from.name());
        for to in Place::all("to") {
            let target = to.unmigrated().await;
            target.restore(&taken, NOW - 5).await.unwrap();
            let mut again = expected.clone();
            for t in &mut again.tasks {
                if t.version == RAISED {
                    t.version += 1;
                }
            }
            assert_eq!(
                target.snapshot().await.unwrap(),
                again,
                "{} to {}",
                from.name(),
                to.name()
            );
        }
    }
}

/// Between the backup and the restore anyone may have been given the next numbers.
#[tokio::test]
async fn a_claim_from_before_the_restore_no_longer_counts() {
    for (from, to) in Place::all("claim").iter().zip(Place::all("claimed")) {
        let s = from.store().await;
        for id in ["held", "free"] {
            s.insert_task(id, "work", 10).await.unwrap();
        }
        assert!(
            s.claim_task_leased("held", "ann", 0, 100, 50)
                .await
                .unwrap()
        );
        let board = s.snapshot().await.unwrap();
        assert!(
            s.claim_task_leased("free", "ann", 0, 100, 50)
                .await
                .unwrap()
        );

        let s = to.store().await;
        s.restore(&board, 110).await.unwrap();
        let free = s.get_task("free").await.unwrap().unwrap();
        assert_eq!((free.state.as_str(), free.version), ("open", 110_000));
        // The same name claims both again, as a restarted session does.
        assert!(
            !s.claim_task_leased("free", "ann", 0, 111, 50)
                .await
                .unwrap()
        );
        assert!(
            s.claim_task_leased("free", "ann", free.version, 111, 50)
                .await
                .unwrap()
        );
        for id in ["held", "free"] {
            let before = s.get_task(id).await.unwrap();
            let note = Note::new(format!("late {id}"), 1, "ann", "handoff", "x");
            let old = [
                s.insert_note_fenced(&note, id, "ann", 1, 120).await,
                s.renew_lease(id, "ann", 1, 120, 50).await,
                s.release_task(id, "ann", 1, 120).await,
                s.finish_task(id, "ann", 1, 120, "done").await,
                s.reclaim_expired(id, "ann", 1, 1000, 50).await,
            ];
            for result in old {
                assert!(!result.unwrap(), "{} {id}", to.name());
            }
            assert_eq!(s.get_task(id).await.unwrap(), before, "{}", to.name());
        }
        assert_eq!(s.count_notes().await.unwrap(), 0, "{}", to.name());

        let held = s.get_task("held").await.unwrap().unwrap();
        assert_eq!(held.owner.as_deref(), Some("ann"));
        assert_eq!((held.version, held.lease_until), (110_000, Some(150)));
        let version = held.version;
        for (now, taken) in [(149, false), (150, true)] {
            let got = s.reclaim_expired("held", "bob", version, now, 50).await;
            assert_eq!(got.unwrap(), taken, "{} at {now}", to.name());
        }
    }
}

/// The board has a task for `box`, which was for `pc` first, and one that `pc` holds.
#[tokio::test]
async fn a_task_is_still_for_the_same_name_after_a_restore() {
    for (from, to) in Place::all("for").iter().zip(Place::all("for_again")) {
        let s = from.store().await;
        for id in ["open", "held"] {
            let mut new = NewTask::new(id, "work", "lead");
            new.assignee = text("pc");
            s.create_task(&new, 10).await.unwrap();
        }
        let claim = s.claim_task_leased("held", "pc/ann", 0, 100, 50).await;
        assert!(claim.unwrap());
        assert!(s.assign_task("open", Some("box"), 0, 100).await.unwrap());
        let board = s.snapshot().await.unwrap();

        let s = to.store().await;
        s.restore(&board, 110).await.unwrap();
        let name = to.name();
        let restored = s.snapshot().await.unwrap();
        let mut expected = board.clone();
        for t in &mut expected.tasks {
            t.version = 110_000;
        }
        assert_eq!(restored, expected, "{name}");

        for (id, version) in [("open", 1), ("held", 1), ("held", 110_000)] {
            let late = s.assign_task(id, Some("lab"), version, 149).await;
            assert!(!late.unwrap(), "{name}: {id} at {version}");
        }
        for refused in [
            s.claim_task_leased("open", "pc/ann", 110_000, 150, 50)
                .await,
            s.reclaim_expired("held", "box/w3", 110_000, 150, 50).await,
        ] {
            assert!(
                matches!(&refused, Err(Error::Refused { code, .. }) if code == "not_for_you"),
                "{name}: {refused:?}"
            );
        }
        assert_eq!(s.snapshot().await.unwrap(), restored, "{name}");

        let claim = s
            .claim_task_leased("open", "box/w3", 110_000, 150, 50)
            .await;
        assert!(claim.unwrap(), "{name}");
        assert!(s.assign_task("held", None, 110_000, 150).await.unwrap());
        let claim = s
            .claim_task_leased("held", "box/w3", 110_001, 150, 50)
            .await;
        assert!(claim.unwrap(), "{name}");
    }
}

/// A claim made after the first restore must not count after the second.
#[tokio::test]
async fn two_restores_of_one_board_give_different_numbers() {
    let mut board = Snapshot::default();
    board.tasks.push(Task::new("t", "work"));
    let mut seen = Vec::new();
    for place in Place::all("twice") {
        let now = NOW + i64::try_from(seen.len()).unwrap();
        let s = place.store().await;
        s.restore(&board, now).await.unwrap();
        seen.push(s.get_task("t").await.unwrap().unwrap().version);
    }
    let count = seen.len();
    seen.dedup();
    assert_eq!(seen.len(), count, "{seen:?}");
}

/// With a clock that is far behind, the number still rises.
#[tokio::test]
async fn a_number_above_the_time_rises_by_one() {
    for place in Place::all("above") {
        let mut board = Snapshot::default();
        for (id, version) in [("below", 9_999), ("same", 10_000), ("over", 10_001)] {
            let mut t = Task::new(id, "");
            t.version = version;
            board.tasks.push(t);
        }
        let s = place.store().await;
        s.restore(&board, 10).await.unwrap();
        for (id, version) in [("below", 10_000), ("same", 10_001), ("over", 10_002)] {
            let t = s.get_task(id).await.unwrap().unwrap();
            assert_eq!(t.version, version, "{} {id}", place.name());
        }
    }
}

#[tokio::test]
async fn a_note_sent_again_after_a_restore_is_still_stored_once() {
    for place in Place::all("again") {
        let mut board = Snapshot::default();
        board
            .notes
            .push(Note::new("n", 5, "ann", "decision", "first"));
        let s = place.store().await;
        s.restore(&board, NOW).await.unwrap();
        for (id, count) in [("n", 1), ("later", 2)] {
            let note = Note::new(id, 6, "bob", "decision", "second");
            s.insert_note(&note, NOW).await.unwrap();
            assert_eq!(s.count_notes().await.unwrap(), count, "{}", place.name());
        }
        let kept = s.get_note("n").await.unwrap().unwrap();
        assert_eq!(kept, board.notes[0], "{}", place.name());
    }
}

#[tokio::test]
async fn a_database_that_is_not_empty_is_refused_and_not_changed() {
    for (rows, says) in [
        ((1, 0), "1 task and 0 notes"),
        ((0, 2), "0 tasks and 2 notes"),
    ] {
        for place in Place::all("full") {
            let s = place.store().await;
            for i in 0..rows.0 {
                s.insert_task(&format!("t{i}"), "x", 1).await.unwrap();
            }
            for i in 0..rows.1 {
                let note = Note::new(format!("n{i}"), 1, "a", "k", "b");
                s.insert_note(&note, 1).await.unwrap();
            }
            let before = s.snapshot().await.unwrap();
            assert_not_empty(s.restore(&odd_board(), NOW).await, says, &place);
            assert_eq!(s.snapshot().await.unwrap(), before, "{}", place.name());
        }
    }
}

#[tokio::test]
async fn a_database_that_has_only_a_limit_is_refused_and_not_changed() {
    for place in Place::all("limit") {
        let s = place.store().await;
        let mut limits = Snapshot::default();
        limits.repo_limits.push(RepoLimit::new("web", 0));
        s.restore(&limits, NOW).await.unwrap();
        let says = "0 tasks and 0 notes, and 1 repo limit";
        assert_not_empty(s.restore(&odd_board(), NOW).await, says, &place);
        assert_eq!(s.snapshot().await.unwrap(), limits, "{}", place.name());
    }
}

/// The tables of failure memory and ended tasks are not empty either.
#[tokio::test]
async fn a_database_that_has_only_other_rows_is_refused_and_not_changed() {
    let mut end = Snapshot::default();
    end.task_ends.push(TaskEnd::new("t", 1, "failed"));
    let mut fail = Snapshot::default();
    fail.failures
        .push(Failure::new("f", "t", 1, "test", "ann", 1, "x"));
    let mut event = Snapshot::default();
    event
        .failure_events
        .push(FailureEvent::new("e", "f", 1, "rerun", "ann", "ok"));
    let mut lesson = Snapshot::default();
    lesson
        .lessons
        .push(Lesson::new("l", "f", "web", vec![], "x"));
    for (i, (board, says)) in [
        (&end, "1 task end"),
        (&fail, "1 failure"),
        (&event, "1 failure event"),
        (&lesson, "1 lesson"),
    ]
    .into_iter()
    .enumerate()
    {
        for place in Place::all(&format!("other_rows_{i}")) {
            let s = place.store().await;
            s.restore(board, NOW).await.unwrap();
            assert_not_empty(s.restore(&odd_board(), NOW).await, says, &place);
            assert_eq!(s.snapshot().await.unwrap(), *board, "{}", place.name());
        }
    }
}

/// Such a link would make every task with one of its two ids wait or be refused.
#[tokio::test]
async fn a_database_that_has_only_links_is_refused_and_not_changed() {
    for place in Place::all("link") {
        let s = place.store().await;
        let mut links = Snapshot::default();
        for (more, says) in [
            ("a", "0 tasks and 0 notes, and 1 task link"),
            ("b", "0 tasks and 0 notes, and 2 task links"),
        ] {
            place
                .sql(&[format!("INSERT INTO task_blockers VALUES ('t', '{more}')")])
                .await;
            links.links.push(Link::new("t", more));
            assert_not_empty(s.restore(&odd_board(), NOW).await, says, &place);
            assert_eq!(s.snapshot().await.unwrap(), links, "{}", place.name());
        }
    }
}

/// Neither is kept with a task, so a restore would lose them or store a word that no
/// task can have. It is refused before the tables are made.
#[tokio::test]
async fn a_board_whose_tasks_are_as_a_reader_sees_them_is_refused() {
    for place in Place::all("reader") {
        let s = place.store().await;
        let waits = ["b", "t"].map(|id| Task::new(id, "x"));
        let mut board = Snapshot::default();
        board.tasks.extend(waits);
        board.links.push(Link::new("t", "b"));
        s.restore(&board, NOW).await.unwrap();
        let shown = s.get_task("t").await.unwrap().unwrap();
        let mut only_state = Task::new("t", "x");
        only_state.state.clone_from(&shown.state);
        let mut only_blockers = shown;
        only_blockers.state = "open".into();

        for (task, says) in [
            (
                only_state,
                "the state `waiting` is not stored; it follows from `links`",
            ),
            (
                only_blockers,
                "the blockers of a task go in `links`, not in `blocked_by`",
            ),
        ] {
            let empty = Place::all("reader_to");
            let mut board = Snapshot::default();
            board.tasks.extend([Task::new("b", "x"), task]);
            for to in empty {
                match to.unmigrated().await.restore(&board, NOW).await {
                    Err(Error::Refused { code, message }) => {
                        assert_eq!((code.as_str(), message.as_str()), ("invalid", says));
                    }
                    other => panic!("{}: {other:?}", to.name()),
                }
                assert!(to.columns().await.is_empty(), "{}", to.name());
            }
        }
    }
}

/// As `set_repo_limit` refuses it, and before the tables are made. 0 pauses the repo.
#[tokio::test]
async fn a_limit_below_0_is_refused_and_nothing_is_made() {
    let board = |limits: [i64; 3]| {
        let mut board = odd_board();
        board.repo_limits = ["api", "docs", "web"]
            .into_iter()
            .zip(limits)
            .map(|(repo, limit)| RepoLimit::new(repo, limit))
            .collect();
        board
    };
    for place in Place::all("below") {
        let s = place.unmigrated().await;
        for at in 0..3 {
            let mut limits = [0, 1, 2];
            limits[at] = -1;
            match s.restore(&board(limits), NOW).await {
                Err(Error::Refused { code, message }) => {
                    assert_eq!(code, "invalid", "{limits:?}, {}", place.name());
                    assert_eq!(message, "`limit` must be 0 or more, not -1");
                }
                other => panic!("{limits:?}, {}: {other:?}", place.name()),
            }
            let made = place.columns().await;
            assert!(made.is_empty(), "{limits:?}, {}", place.name());
        }
        s.restore(&board([0, 1, 2]), NOW).await.unwrap();
        let left = s.snapshot().await.unwrap();
        assert_eq!(left, restored(board([0, 1, 2])), "{}", place.name());
    }
}

/// Failure memory is checked like every other row, before the tables are made.
#[tokio::test]
async fn bad_failure_memory_is_refused_before_the_tables_are_made() {
    let mut failure = Snapshot::default();
    failure.failures.push(Failure::new(
        "f",
        "t",
        1,
        "test",
        "ann",
        1,
        "x".repeat(1025),
    ));
    let mut event = Snapshot::default();
    event
        .failure_events
        .push(FailureEvent::new("e", "f", 1, "done", "ann", ""));
    let mut lesson = Snapshot::default();
    lesson
        .lessons
        .push(Lesson::new("l", "f", "r", vec![], "a\nb\nc\nd\ne\nf"));
    for place in Place::all("bad_memory") {
        let s = place.unmigrated().await;
        for (board, says) in [
            (&failure, "`summary` must be at most 1024 bytes"),
            (&event, "`what` must be one of"),
            (&lesson, "`text` must have at most 5 lines"),
        ] {
            match s.restore(board, NOW).await {
                Err(Error::Refused { code, message }) => {
                    assert_eq!(code, "invalid", "{}: {message}", place.name());
                    assert!(message.contains(says), "{}: {message}", place.name());
                }
                other => panic!("{}: {other:?}", place.name()),
            }
            assert!(place.columns().await.is_empty(), "{}", place.name());
        }
    }
}

/// An older database would be upgraded for nothing, and older servers must not open an
/// upgraded one.
#[tokio::test]
async fn an_older_database_that_is_not_empty_is_not_even_upgraded() {
    for way in WAYS {
        for place in Place::all("older") {
            let s = place.unmigrated().await;
            place
                .sql(&[
                    "CREATE TABLE notes (id TEXT PRIMARY KEY, ts BIGINT NOT NULL,
                     author TEXT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL)"
                        .into(),
                    "INSERT INTO notes VALUES ('n', 1, 'ann', 'k', 'b')".into(),
                ])
                .await;
            assert_not_empty(restore_odd(way, &s).await, "1 note", &place);
            let columns: Vec<_> = place
                .columns()
                .await
                .into_iter()
                .map(|c| (c.table, c.name, c.is_text))
                .collect();
            let old = ["id", "ts", "author", "kind", "body"]
                .map(|c| ("notes".to_owned(), c.to_owned(), c != "ts"));
            assert_eq!(columns, old, "{way:?} {}", place.name());
        }
    }
}

#[tokio::test]
async fn an_empty_database_from_a_newer_version_is_refused() {
    for way in WAYS {
        for place in Place::all("newer") {
            let s = place.store().await;
            let newer = SCHEMA_NUMBER + 1;
            let sql = format!("UPDATE schema_version SET version = {newer}");
            place.sql(&[sql]).await;
            let result = restore_odd(way, &s).await;
            assert!(
                matches!(&result, Err(Error::Unsupported(e)) if e.contains("use a newer one")),
                "{way:?} {}: {result:?}",
                place.name()
            );
            assert_eq!(s.count_notes().await.unwrap(), 0, "{}", place.name());
        }
    }
}

#[tokio::test]
async fn records_of_ended_tasks_come_back_in_order() {
    let mut board = Snapshot::default();
    board.task_ends.extend([
        TaskEnd::new("t", 10, "failed"),
        TaskEnd::new("t", 2, "cancelled"),
        TaskEnd::new("a", 1, "failed"),
    ]);
    let mut expected = board.clone();
    expected
        .task_ends
        .sort_by(|a, b| (&a.task, a.version).cmp(&(&b.task, b.version)));
    for place in Place::all("ends_order") {
        let s = place.store().await;
        s.restore(&board, NOW).await.unwrap();
        assert_eq!(s.snapshot().await.unwrap(), expected, "{}", place.name());
    }
}

#[tokio::test]
async fn failure_memory_comes_back_in_order() {
    let mut board = Snapshot::default();
    board
        .failures
        .extend([Failure::new("b", "t", 1, "test", "ann", 1, "x")]);
    board
        .failures
        .push(Failure::new("a", "t", 1, "test", "ann", 1, "x"));
    let event = |what: &str, author: &str, result: &str, id: &str| {
        FailureEvent::new(id, "f", 7, what, author, result)
    };
    board.failure_events.extend([
        event("proof", "a", "a", "w"),
        event("parked", "b", "a", "x"),
        event("parked", "a", "b", "y"),
        event("parked", "a", "a", "z"),
    ]);
    board.lessons.extend([
        Lesson::new("b", "f", "web", vec![], "x"),
        Lesson::new("a", "f", "web", vec![], "x"),
    ]);
    let mut expected = board.clone();
    expected.failures.sort_by(|a, b| a.id.cmp(&b.id));
    expected.failure_events.sort_by(|a, b| {
        (&a.failure, a.ts, &a.what, &a.author, &a.result, &a.id)
            .cmp(&(&b.failure, b.ts, &b.what, &b.author, &b.result, &b.id))
    });
    expected.lessons.sort_by(|a, b| a.id.cmp(&b.id));
    for place in Place::all("memory_order") {
        let s = place.store().await;
        s.restore(&board, NOW).await.unwrap();
        assert_eq!(s.snapshot().await.unwrap(), expected, "{}", place.name());
    }
}

/// The repeated id is the last row, so every other row was written before it failed.
#[tokio::test]
async fn a_restore_that_fails_half_way_keeps_nothing_and_can_run_again() {
    for place in Place::all("half") {
        let mut bad = odd_board();
        bad.notes.push(bad.notes[0].clone());
        let s = place.store().await;
        let result = s.restore(&bad, NOW).await;
        assert!(
            matches!(result, Err(Error::Backend(_))),
            "{}: {result:?}",
            place.name()
        );
        let left = s.snapshot().await.unwrap();
        assert_eq!(left, Snapshot::default(), "{}", place.name());
        s.restore(&odd_board(), NOW).await.unwrap();
        let expected = restored(odd_board());
        assert_eq!(s.snapshot().await.unwrap(), expected, "{}", place.name());
        s.insert_task("next", "x", NOW).await.unwrap();
    }
}

/// The database here changes the rows on their way: Postgres with a trigger, and Turso
/// with ids that it sorts, and so returns, in another order.
#[tokio::test]
async fn a_restore_that_reads_back_other_rows_keeps_nothing() {
    for what in ["notes", "failures", "failure_events", "lessons"] {
        for place in Place::all(&format!("changed_{what}")) {
            let s = place.unmigrated().await;
            if matches!(place, Place::Turso { .. }) {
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
            } else {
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
            let mut board = Snapshot::default();
            match what {
                "notes" => {
                    for id in ["B", "a"] {
                        board.notes.push(Note::new(id, 1, "ann", "k", "b"));
                    }
                }
                "failures" => {
                    for id in ["B", "a"] {
                        board
                            .failures
                            .push(Failure::new(id, "t", 1, "test", "ann", 1, "broke"));
                    }
                }
                "failure_events" => {
                    for (id, failure) in [("1", "B"), ("2", "a")] {
                        board
                            .failure_events
                            .push(FailureEvent::new(id, failure, 1, "rerun", "ann", "ok"));
                    }
                }
                "lessons" => {
                    for id in ["B", "a"] {
                        board
                            .lessons
                            .push(Lesson::new(id, "f", "web", vec![], "text"));
                    }
                }
                _ => unreachable!(),
            }
            let result = s.restore(&board, NOW).await;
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

/// Text that Postgres cannot make shorter, and longer than its index takes.
fn long_id() -> String {
    let mut n: u32 = 1;
    let mut next = || {
        n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        char::from(b'!' + u8::try_from((n >> 24) % 90).unwrap())
    };
    (0..10_000).map(|_| next()).collect()
}

/// Turso stored U+0000 and ids of any length until ADR 0060, and such a board must still
/// go back into Turso.
#[tokio::test]
async fn rows_that_postgres_cannot_store_go_back_into_turso_only() {
    let mut in_task = Snapshot::default();
    let mut task = Task::new("t", "x");
    task.owner = text("a\0b");
    in_task.tasks.push(task);
    let mut in_note = Snapshot::default();
    in_note.notes.push(Note::new("n", 1, "ann", "k", "a\0b"));
    let mut in_id = Snapshot::default();
    in_id
        .notes
        .push(Note::new(long_id(), 1, "ann", "k", "long"));
    let mut in_repo = Snapshot::default();
    in_repo.repo_limits.push(RepoLimit::new("a\0b", 1));
    let mut in_link = Snapshot::default();
    in_link.links.push(Link::new("t", "a\0b"));
    for (board, says) in [
        (in_task, "task \"t\""),
        (in_note, "note \"n\""),
        (in_id, "index row"),
        (in_repo, r#"repo limit "a\0b""#),
        (in_link, "task link \"t\""),
    ] {
        for place in Place::all("nul") {
            let s = place.store().await;
            let result = s.restore(&board, NOW).await;
            let left = s.snapshot().await.unwrap();
            if matches!(place, Place::Turso { .. }) {
                result.unwrap();
                assert_eq!(left, restored(board.clone()), "{}", place.name());
            } else {
                match result {
                    Err(Error::Refused { code, message }) => {
                        assert_eq!(code, "invalid");
                        assert!(message.contains(says), "{message}");
                    }
                    other => panic!("{other:?}"),
                }
                assert_eq!(left, Snapshot::default());
            }
        }
    }
}

/// A server holds its database; so may the store that restores.
#[tokio::test]
async fn a_postgres_database_that_a_server_holds_is_refused() {
    for way in WAYS {
        for place in Place::all("held") {
            let Place::Postgres { url, schema } = &place else {
                continue;
            };
            let server = place.store().await;
            server.hold().await.unwrap();
            let other = PgStore::open_in_schema(url, schema).await.unwrap();
            let asked = Instant::now();
            let result = restore_odd(way, &other).await;
            assert!(matches!(result, Err(Error::NotHeld(_))), "{result:?}");
            assert!(asked.elapsed() < Duration::from_secs(20));
            assert_eq!(server.snapshot().await.unwrap(), Snapshot::default());
            restore_odd(way, &server).await.unwrap();
            let expected = odd_restored(way);
            assert_eq!(server.snapshot().await.unwrap(), expected);
        }
    }
}

/// Two restores can both find the database empty before one of them gets the lock.
#[tokio::test]
async fn rows_that_come_while_a_restore_waits_for_the_lock_are_kept() {
    for way in WAYS {
        for place in Place::all("waits") {
            let Place::Postgres { url, schema } = &place else {
                continue;
            };
            let server = place.store().await;
            server.hold().await.unwrap();
            let other = PgStore::open_in_schema(url, schema).await.unwrap();
            let restore = tokio::spawn(async move { restore_odd(way, &other).await });

            let mut conn = place::pg_connection(url, schema).await;
            let asked = Instant::now();
            let waiting = "SELECT EXISTS (SELECT 1 FROM pg_locks
                WHERE locktype = 'advisory' AND NOT granted AND objid = (
                    SELECT oid FROM pg_namespace WHERE nspname = current_schema()))";
            while !sqlx::query_scalar::<_, bool>(waiting)
                .fetch_one(&mut conn)
                .await
                .unwrap()
            {
                assert!(asked.elapsed() < Duration::from_secs(8), "no wait");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            server.insert_task("mine", "x", 1).await.unwrap();
            let before = server.snapshot().await.unwrap();
            drop(server);

            assert_not_empty(restore.await.unwrap(), "1 task and 0 notes", &place);
            let left = place.store().await.snapshot().await.unwrap();
            assert_eq!(left, before);
        }
    }
}

/// The same on Turso, where a write that has begun holds up the restore but not its first look.
#[tokio::test]
async fn a_row_written_while_a_restore_waits_for_its_turn_is_kept() {
    for way in WAYS {
        for place in Place::all("turn") {
            let Place::Turso { dir, .. } = &place else {
                continue;
            };
            let s = place.store().await;
            let writer = place::turso_connection(dir).await;
            writer.execute("BEGIN IMMEDIATE", ()).await.unwrap();
            let insert =
                "INSERT INTO tasks (id, title, state, version) VALUES ('mine', 'x', 'open', 0)";
            writer.execute(insert, ()).await.unwrap();
            let commit = async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                writer.execute("COMMIT", ()).await.unwrap();
            };
            let (restored, ()) = tokio::join!(restore_odd(way, &s), commit);

            assert_not_empty(restored, "1 task and 0 notes", &place);
            let left = s.snapshot().await.unwrap();
            assert_eq!((left.tasks.len(), left.notes.len()), (1, 0));
        }
    }
}
