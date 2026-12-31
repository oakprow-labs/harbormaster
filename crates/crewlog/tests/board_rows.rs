//! `Store::snapshot_rows` and `Store::restore_rows`: a board row by row, with the same result
//! as the whole of it at once. Each test runs on every database in `place`.

use std::sync::mpsc::channel;

use crewlog::{
    Error, Failure, FailureEvent, Lesson, Link, Note, RepoLimit, RestoreRows, Snapshot,
    SnapshotRow, Store, Task, TaskEnd,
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
    let task = rows_of(&board()).remove(0);
    for place in Place::all("refused") {
        let s = place.unmigrated().await;
        for (rows, says) in [
            (vec![waiting.clone()], "`waiting`"),
            (vec![note("a", 1), below.clone()], "must be 0 or more"),
            (vec![note("b", 1), note("a", 1)], "order"),
            (vec![note("a", 2), note("b", 1)], "order"),
            (vec![note("a", 1), task.clone()], "order"),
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
    for place in Place::all("other_rows") {
        let s = place.unmigrated().await;
        let changes: &[&str] = if matches!(place, Place::Turso { .. }) {
            &[
                "CREATE TABLE notes (id TEXT COLLATE NOCASE PRIMARY KEY, ts INTEGER NOT NULL,
               author TEXT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL)",
            ]
        } else {
            s.migrate().await.unwrap();
            &[
                "CREATE FUNCTION change() RETURNS trigger LANGUAGE plpgsql AS
                 $$ BEGIN NEW.body := 'other'; RETURN NEW; END $$",
                "CREATE TRIGGER change BEFORE INSERT ON notes
                 FOR EACH ROW EXECUTE FUNCTION change()",
            ]
        };
        let changes: Vec<_> = changes.iter().map(|sql| sql.to_string()).collect();
        place.sql(&changes).await;
        let rows = ["B", "a"].map(|id| SnapshotRow::Note(Note::new(id, 1, "ann", "k", "b")));
        let result = s.restore_rows(&mut Passes::all(&rows), NOW).await;
        assert!(
            matches!(&result, Err(Error::Backend(e)) if e.contains("as they were written")),
            "{}: {result:?}",
            place.name()
        );
        assert_eq!(s.count_notes().await.unwrap(), 0, "{}", place.name());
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
