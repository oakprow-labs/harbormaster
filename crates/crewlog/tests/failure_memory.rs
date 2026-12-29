//! Failure memory: the three tables, their store functions, an upgrade that keeps every
//! row, and a snapshot and restore that keep every record. Each test runs on every
//! database in `place`.

use crewlog::{
    Db, Error, Failure, FailureEvent, FailureFile, Lesson, SCHEMA_NUMBER, Snapshot, Store,
};

mod place;

use place::Place;

/// What a build at schema number 6 leaves, in types that both databases know.
const NUMBER_6: [&str; 9] = [
    "CREATE TABLE notes (id TEXT PRIMARY KEY, ts BIGINT NOT NULL, author TEXT NOT NULL,
     kind TEXT NOT NULL, body TEXT NOT NULL, task TEXT, received_at BIGINT)",
    "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL, state TEXT NOT NULL,
     owner TEXT, version BIGINT NOT NULL, lease_until BIGINT, repo TEXT, assignee TEXT,
     created_by TEXT, created_at BIGINT, updated_at BIGINT, brief TEXT)",
    "CREATE TABLE repo_limits (repo TEXT PRIMARY KEY, max_claims BIGINT NOT NULL)",
    "CREATE TABLE task_blockers (task TEXT NOT NULL, blocker TEXT NOT NULL,
     PRIMARY KEY (task, blocker))",
    "CREATE TABLE task_ends (task TEXT NOT NULL, version BIGINT NOT NULL,
     state TEXT NOT NULL, owner TEXT, ended_at BIGINT, PRIMARY KEY (task, version))",
    "CREATE TABLE schema_version (id INTEGER PRIMARY KEY, version BIGINT NOT NULL)",
    "INSERT INTO schema_version VALUES (1, 6)",
    "INSERT INTO tasks VALUES
     ('t1', 'x', 'failed', 'ann', 2, NULL, 'web', NULL, 'lead', 10, 100, 'do this')",
    "INSERT INTO notes VALUES ('n1', 7, 'ann', 'handoff', 'keep me', 't1', 101)",
];
const OLD_ROWS: [&str; 3] = [
    "INSERT INTO repo_limits VALUES ('web', 2)",
    "INSERT INTO task_blockers VALUES ('t1', 't1')",
    "INSERT INTO task_ends VALUES ('t1', 1, 'failed', 'ann', 99)",
];

fn sample() -> Snapshot {
    let mut f1 = Failure::new("f1", "t1", 2, "test", "ann", 100, "");
    f1.start_commit = "abc123".into();
    f1.fingerprint = "deadbeef".into();
    f1.summary = "a \"quoted\"\nsummary\twith \\ slash and é".into();
    f1.files = vec![
        FailureFile::new("src/a\"b\\c.rs", "hash\t1", 12),
        FailureFile::new("é\n", "hash2", 0),
    ];
    f1.parent = Some("f0".into());
    let f0 = Failure::new("f0", "t0", 1, "build", "bob", -5, "x");

    let mut events = vec![
        FailureEvent::new("e1", "f1", 200, "solved", "bob", "fixed"),
        FailureEvent::new("e2", "f1", 100, "replayed", "ann", "same"),
        FailureEvent::new("e3", "f0", 50, "parked", "ann", ""),
    ];
    events.sort_by(|a, b| {
        (&a.failure, a.ts, &a.what, &a.author, &a.result, &a.id)
            .cmp(&(&b.failure, b.ts, &b.what, &b.author, &b.result, &b.id))
    });

    let mut l = Lesson::new(
        "l1",
        "f1",
        "org/app",
        vec!["src/a.rs".into(), "é \"x\"".into()],
        "one\ntwo\nthree\nfour\nfive",
    );
    l.state = "active".into();
    l.times_shown = 3;
    l.times_failed_after = 1;
    let mut l0 = Lesson::new("l0", "f0", "web", vec![], "x");
    l0.state = "parked".into();
    l0.times_shown = i64::MAX;

    let mut board = Snapshot::default();
    board.failures = vec![f0, f1];
    board.failure_events = events;
    board.lessons = vec![l0, l];
    board
}

#[tokio::test]
async fn an_upgrade_from_number_6_keeps_every_row_and_adds_the_three_tables() {
    for place in Place::all("failure_upgrade") {
        let s = place.unmigrated().await;
        place.sql(&NUMBER_6.map(str::to_owned)).await;
        place.sql(&OLD_ROWS.map(str::to_owned)).await;
        for _ in 0..2 {
            s.migrate().await.unwrap();
        }
        assert_eq!(SCHEMA_NUMBER, 7, "{}", place.name());
        let mut columns: Vec<_> = place
            .columns()
            .await
            .into_iter()
            .filter(|c| ["failures", "failure_events", "lessons"].contains(&c.table.as_str()))
            .map(|c| (c.table, c.name, c.is_text))
            .collect();
        columns.sort();
        let expected: Vec<_> = [
            ("failure_events", "author", true),
            ("failure_events", "failure", true),
            ("failure_events", "id", true),
            ("failure_events", "result", true),
            ("failure_events", "ts", false),
            ("failure_events", "what", true),
            ("failures", "author", true),
            ("failures", "claim_version", false),
            ("failures", "files", true),
            ("failures", "fingerprint", true),
            ("failures", "id", true),
            ("failures", "kind", true),
            ("failures", "parent", true),
            ("failures", "start_commit", true),
            ("failures", "summary", true),
            ("failures", "task", true),
            ("failures", "ts", false),
            ("lessons", "failure", true),
            ("lessons", "id", true),
            ("lessons", "paths", true),
            ("lessons", "repo", true),
            ("lessons", "state", true),
            ("lessons", "text", true),
            ("lessons", "times_failed_after", false),
            ("lessons", "times_shown", false),
        ]
        .into_iter()
        .map(|(table, name, is_text)| (table.to_owned(), name.to_owned(), is_text))
        .collect();
        assert_eq!(columns, expected, "{}", place.name());
        let board = s.snapshot().await.unwrap();
        assert_eq!(board.tasks.len(), 1, "{}", place.name());
        assert_eq!(board.tasks[0].id, "t1");
        assert_eq!(board.notes.len(), 1, "{}", place.name());
        assert_eq!(board.repo_limits.len(), 1, "{}", place.name());
        assert_eq!(board.links.len(), 1, "{}", place.name());
        assert_eq!(board.task_ends.len(), 1, "{}", place.name());
        assert!(board.failures.is_empty(), "{}", place.name());
        assert!(board.failure_events.is_empty(), "{}", place.name());
        assert!(board.lessons.is_empty(), "{}", place.name());

        let failure = Failure::new("f", "t1", 2, "test", "ann", 10, "broke");
        s.insert_failure(&failure).await.unwrap();
        let event = FailureEvent::new("e", "f", 11, "rerun", "ann", "again");
        s.insert_failure_event(&event).await.unwrap();
        let lesson = Lesson::new("l", "f", "web", vec!["a".into()], "text");
        s.insert_lesson(&lesson).await.unwrap();
        let board = s.snapshot().await.unwrap();
        assert_eq!(board.failures, [failure], "{}", place.name());
        assert_eq!(board.failure_events, [event], "{}", place.name());
        assert_eq!(board.lessons, [lesson], "{}", place.name());
    }
}

#[tokio::test]
async fn every_failure_event_and_lesson_field_comes_back_from_a_snapshot() {
    let expected = sample();
    for place in Place::all("failure_fields") {
        let s = place.store().await;
        for f in &expected.failures {
            s.insert_failure(f).await.unwrap();
        }
        for e in &expected.failure_events {
            s.insert_failure_event(e).await.unwrap();
        }
        for l in &expected.lessons {
            s.insert_lesson(l).await.unwrap();
        }
        assert_eq!(
            s.get_failure("f1").await.unwrap().unwrap(),
            expected.failures[1]
        );
        assert_eq!(s.get_failure("missing").await.unwrap(), None);
        assert_eq!(s.list_failures().await.unwrap(), expected.failures);
        let f1_events: Vec<_> = expected
            .failure_events
            .iter()
            .filter(|e| e.failure == "f1")
            .cloned()
            .collect();
        assert_eq!(s.list_failure_events("f1").await.unwrap(), f1_events);
        assert_eq!(
            s.get_lesson("l1").await.unwrap().unwrap(),
            expected.lessons[1]
        );
        assert_eq!(s.get_lesson("missing").await.unwrap(), None);
        assert_eq!(s.list_lessons().await.unwrap(), expected.lessons);
        assert_eq!(s.snapshot().await.unwrap(), expected, "{}", place.name());
    }
}

#[tokio::test]
async fn failure_records_survive_a_restore_from_any_database_into_any_other() {
    let expected = sample();
    for from in Place::all("failure_from") {
        let source = from.store().await;
        source.restore(&expected, 1000).await.unwrap();
        let taken = source.snapshot().await.unwrap();
        assert_eq!(taken, expected, "from {}", from.name());
        for to in Place::all("failure_to") {
            let target = to.unmigrated().await;
            target.restore(&taken, 1001).await.unwrap();
            assert_eq!(
                target.snapshot().await.unwrap(),
                expected,
                "{} to {}",
                from.name(),
                to.name()
            );
        }
    }
}

#[tokio::test]
async fn duplicate_ids_keep_the_first_failure_and_lesson() {
    for place in Place::all("failure_dup") {
        let s = place.store().await;
        let mut first = Failure::new("f", "t", 1, "k", "ann", 1, "x");
        first.summary = "first".into();
        let mut second = first.clone();
        second.summary = "second".into();
        s.insert_failure(&first).await.unwrap();
        assert_code(s.insert_failure(&second).await, "already_exists", &place);
        assert_eq!(s.get_failure("f").await.unwrap().unwrap(), first);

        let mut first = Lesson::new("l", "f", "web", vec![], "first");
        first.state = "active".into();
        let mut second = first.clone();
        second.text = "second".into();
        s.insert_lesson(&first).await.unwrap();
        assert_code(s.insert_lesson(&second).await, "already_exists", &place);
        assert_eq!(s.get_lesson("l").await.unwrap().unwrap(), first);
    }
}

#[tokio::test]
async fn bad_failures_events_and_lessons_are_refused_and_write_nothing() {
    for place in Place::all("failure_bad") {
        let s = place.store().await;
        let mut f = Failure::new("f", "t", 1, "k", "ann", 1, "x");
        f.summary = "x".repeat(1025);
        assert!(matches!(
            s.insert_failure(&f).await,
            Err(Error::Refused { .. })
        ));
        f.summary = "x".repeat(1024);
        f.files = (0..33)
            .map(|i| FailureFile::new(format!("f{i}"), "h", i))
            .collect();
        assert!(matches!(
            s.insert_failure(&f).await,
            Err(Error::Refused { .. })
        ));
        f.files.truncate(32);
        s.insert_failure(&f).await.unwrap();
        assert_eq!(s.get_failure("f").await.unwrap().unwrap().files.len(), 32);

        for what in ["", "done", "Replayed", "replay"] {
            let e = FailureEvent::new("bad", "f", 2, what, "ann", "r");
            assert!(
                matches!(s.insert_failure_event(&e).await, Err(Error::Refused { .. })),
                "{what:?}"
            );
        }
        for what in ["replayed", "rerun", "solved", "proof", "parked"] {
            let e = FailureEvent::new(what, "f", 2, what, "ann", "r");
            s.insert_failure_event(&e).await.unwrap();
        }
        assert_eq!(s.list_failure_events("f").await.unwrap().len(), 5);

        let mut l = Lesson::new("l", "f", "web", vec![], "x".repeat(1001));
        assert!(matches!(
            s.insert_lesson(&l).await,
            Err(Error::Refused { .. })
        ));
        l.text = "x".repeat(1000);
        s.insert_lesson(&l).await.unwrap();
        l.id = "l2".into();
        l.text = "a\nb\nc\nd\ne\nf".into();
        assert!(matches!(
            s.insert_lesson(&l).await,
            Err(Error::Refused { .. })
        ));
        l.text = "a\nb\nc\nd\ne".into();
        s.insert_lesson(&l).await.unwrap();

        let mut f0 = Failure::new("nul", "t", 1, "k", "ann", 1, "x");
        f0.summary = "a\0b".into();
        assert!(matches!(
            s.insert_failure(&f0).await,
            Err(Error::Refused { .. })
        ));
        assert_eq!(s.get_failure("nul").await.unwrap(), None);
        assert_eq!(s.list_failures().await.unwrap().len(), 1);
        assert_eq!(s.list_lessons().await.unwrap().len(), 2);
    }
}

/// The insert and the restore refuse the same.
#[tokio::test]
async fn a_size_or_a_count_below_0_is_refused() {
    let mut failure = Failure::new("f", "t", 1, "k", "ann", 1, "x");
    failure.files = vec![FailureFile::new("a", "h", -1)];
    let mut shown = Lesson::new("l", "f", "web", vec![], "text");
    shown.times_shown = -1;
    let mut failed_after = Lesson::new("l", "f", "web", vec![], "text");
    failed_after.times_failed_after = -1;
    for place in Place::all("failure_below_0") {
        let s = place.store().await;
        let refused = |result: Result<(), Error>| {
            assert!(
                matches!(&result, Err(Error::Refused { code, .. }) if code == "invalid"),
                "{}: {result:?}",
                place.name()
            );
        };
        refused(s.insert_failure(&failure).await);
        let mut board = Snapshot::default();
        board.failures = vec![failure.clone()];
        refused(s.restore(&board, 10).await);
        for lesson in [&shown, &failed_after] {
            refused(s.insert_lesson(lesson).await);
            let mut board = Snapshot::default();
            board.lessons = vec![lesson.clone()];
            refused(s.restore(&board, 10).await);
        }
        assert_eq!(s.snapshot().await.unwrap(), Snapshot::default());
    }
}

#[tokio::test]
async fn a_database_with_only_failure_memory_is_not_empty() {
    for place in Place::all("failure_not_empty") {
        let s = place.store().await;
        let mut board = Snapshot::default();
        board
            .failures
            .push(Failure::new("f", "t", 1, "k", "ann", 1, "x"));
        s.restore(&board, 10).await.unwrap();
        match s.restore(&Snapshot::default(), 11).await {
            Err(Error::Refused { code, message }) => {
                assert_eq!(code, "not_empty", "{}", place.name());
                assert!(
                    message.ends_with("0 tasks and 0 notes, and 1 failure"),
                    "{message}"
                );
            }
            other => panic!("{}: {other:?}", place.name()),
        }
    }
}

fn assert_code<T: std::fmt::Debug>(result: Result<T, Error>, wanted: &str, place: &Place) {
    match result {
        Err(Error::Refused { code, .. }) => assert_eq!(code, wanted, "{}", place.name()),
        other => panic!("{}: wanted {wanted}, got {other:?}", place.name()),
    }
}

fn failure(id: &str) -> Failure {
    Failure::new(id, "t", 1, "test", "ann", 1, "broke")
}

fn event(id: &str, failure: &str) -> FailureEvent {
    FailureEvent::new(id, failure, 2, "rerun", "ann", "again")
}

fn lesson(id: &str, failure: &str) -> Lesson {
    Lesson::new(
        id,
        failure,
        "org/app",
        vec!["src/a.rs".into()],
        "run it twice",
    )
}

async fn with_failure(place: &Place) -> Db {
    let s = place.store().await;
    s.insert_failure(&failure("f")).await.unwrap();
    s
}

/// A writer that lost the reply sends the same records again.
#[tokio::test]
async fn a_record_sent_again_is_stored_once() {
    for place in Place::all("failure_again") {
        let s = with_failure(&place).await;
        for _ in 0..2 {
            s.insert_failure(&failure("f")).await.unwrap();
            s.insert_failure_event(&event("e", "f")).await.unwrap();
            s.insert_lesson(&lesson("l", "f")).await.unwrap();
            assert!(s.count_lesson_shown("l").await.unwrap());
        }
        let board = s.snapshot().await.unwrap();
        assert_eq!(board.failures, [failure("f")], "{}", place.name());
        assert_eq!(board.failure_events, [event("e", "f")], "{}", place.name());
        assert_eq!(board.lessons.len(), 1, "{}", place.name());
        assert_eq!(board.lessons[0].times_shown, 2, "{}", place.name());

        let mut other = event("e", "f");
        other.result = "other".into();
        assert_code(
            s.insert_failure_event(&other).await,
            "already_exists",
            &place,
        );
        assert_eq!(s.list_failure_events("f").await.unwrap(), [event("e", "f")]);
        // Two events that differ only in their id are two events.
        s.insert_failure_event(&event("e2", "f")).await.unwrap();
        assert_eq!(s.list_failure_events("f").await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn a_record_for_a_failure_that_is_not_there_is_refused() {
    for place in Place::all("failure_missing") {
        let s = with_failure(&place).await;
        let said = s.insert_failure_event(&event("e", "nowhere")).await;
        assert_code(said, "no_such_failure", &place);
        let said = s.insert_lesson(&lesson("l", "nowhere")).await;
        assert_code(said, "no_such_failure", &place);
        let mut child = failure("child");
        child.parent = Some("nowhere".into());
        assert_code(s.insert_failure(&child).await, "no_such_failure", &place);
        child.parent = Some("child".into());
        assert_code(s.insert_failure(&child).await, "invalid", &place);
        let board = s.snapshot().await.unwrap();
        assert_eq!(board.failures, [failure("f")], "{}", place.name());
        assert!(board.failure_events.is_empty() && board.lessons.is_empty());

        child.parent = Some("f".into());
        s.insert_failure(&child).await.unwrap();
        assert_eq!(s.get_failure("child").await.unwrap(), Some(child));
    }
}

/// A backup is taken back as it is, even where a row was deleted by hand.
#[tokio::test]
async fn a_restore_keeps_records_of_a_failure_that_is_not_there() {
    for place in Place::all("failure_orphans") {
        let s = place.store().await;
        let mut board = Snapshot::default();
        let mut child = failure("child");
        child.parent = Some("gone".into());
        board.failures.push(child);
        board.failure_events.push(event("e", "gone"));
        board.lessons.push(lesson("l", "gone"));
        s.restore(&board, 10).await.unwrap();
        assert_eq!(s.snapshot().await.unwrap(), board, "{}", place.name());
    }
}

#[tokio::test]
async fn the_records_of_a_removed_task_stay() {
    for place in Place::all("failure_removed_task") {
        let s = with_failure(&place).await;
        s.insert_task("t", "work", 1).await.unwrap();
        s.insert_lesson(&lesson("l", "f")).await.unwrap();
        place
            .sql(&["DELETE FROM tasks WHERE id = 't'".into()])
            .await;
        let board = s.snapshot().await.unwrap();
        assert!(board.tasks.is_empty(), "{}", place.name());
        assert_eq!(board.failures, [failure("f")], "{}", place.name());
        assert_eq!(board.lessons, [lesson("l", "f")], "{}", place.name());
    }
}

/// One text field: its name, the most bytes it takes, and how to set it.
type Field<T> = (&'static str, usize, fn(&mut T, String));

const FAILURE_FIELDS: [Field<Failure>; 10] = [
    ("id", 1024, |f, v| f.id = v),
    ("task", 1024, |f, v| f.task = v),
    ("kind", 200, |f, v| f.kind = v),
    ("author", 200, |f, v| f.author = v),
    ("start_commit", 200, |f, v| f.start_commit = v),
    ("fingerprint", 200, |f, v| f.fingerprint = v),
    ("summary", 1024, |f, v| f.summary = v),
    ("file name", 1024, |f, v| {
        f.files = vec![FailureFile::new(v, "h", 1)]
    }),
    ("file hash", 200, |f, v| {
        f.files = vec![FailureFile::new("a", v, 1)]
    }),
    ("parent", 1024, |f, v| f.parent = Some(v)),
];
const EVENT_FIELDS: [Field<FailureEvent>; 4] = [
    ("id", 1024, |e, v| e.id = v),
    ("failure", 1024, |e, v| e.failure = v),
    ("author", 200, |e, v| e.author = v),
    ("result", 1024, |e, v| e.result = v),
];
const LESSON_FIELDS: [Field<Lesson>; 5] = [
    ("id", 1024, |l, v| l.id = v),
    ("failure", 1024, |l, v| l.failure = v),
    ("repo", 200, |l, v| l.repo = v),
    ("path", 1024, |l, v| l.paths = vec![v]),
    ("text", 1000, |l, v| l.text = v),
];

/// Every record with one field set to each of `values`, to be refused.
fn with_each_field(values: impl Fn(usize) -> Vec<String>) -> Vec<(String, Snapshot)> {
    fn one<T: Clone>(
        fields: &[Field<T>],
        record: T,
        values: &impl Fn(usize) -> Vec<String>,
        out: &mut Vec<(String, Snapshot)>,
        put: fn(&mut Snapshot, T),
    ) {
        for (name, max, set) in fields {
            for value in values(*max) {
                let mut changed = record.clone();
                set(&mut changed, value);
                let mut board = Snapshot::default();
                put(&mut board, changed);
                out.push(((*name).to_owned(), board));
            }
        }
    }
    let mut out = Vec::new();
    let f = failure("g");
    one(&FAILURE_FIELDS, f, &values, &mut out, |b, f| {
        b.failures.push(f)
    });
    let e = event("e", "f");
    one(&EVENT_FIELDS, e, &values, &mut out, |b, e| {
        b.failure_events.push(e);
    });
    let l = lesson("l", "f");
    one(&LESSON_FIELDS, l, &values, &mut out, |b, l| {
        b.lessons.push(l)
    });
    out
}

/// The insert and the restore both refuse each of `boards`, and write nothing.
async fn refused_everywhere(test: &str, boards: &[(String, Snapshot)]) {
    for place in Place::all(test) {
        let s = place.store().await;
        for (name, board) in boards {
            let inserted = if let Some(f) = board.failures.first() {
                s.insert_failure(f).await
            } else if let Some(e) = board.failure_events.first() {
                s.insert_failure_event(e).await
            } else {
                s.insert_lesson(&board.lessons[0]).await
            };
            for result in [inserted, s.restore(board, 10).await] {
                match result {
                    Err(Error::Refused { code, message }) if code == "invalid" => {
                        assert!(message.contains(name.as_str()), "{name}: {message}");
                    }
                    other => panic!("{}, {name}: {other:?} for {board:?}", place.name()),
                }
            }
        }
        assert_eq!(s.snapshot().await.unwrap(), Snapshot::default());
    }
}

#[tokio::test]
async fn every_text_field_takes_its_limit_and_not_one_byte_more() {
    refused_everywhere(
        "failure_over",
        &with_each_field(|max| vec!["x".repeat(max + 1)]),
    )
    .await;
    for place in Place::all("failure_at") {
        let s = with_failure(&place).await;
        let long = "x".repeat(1024);
        s.insert_failure(&failure(&long)).await.unwrap();
        for (i, (_, max, set)) in FAILURE_FIELDS.iter().enumerate() {
            let mut f = failure(&format!("g{i}"));
            // The parent has to be there.
            set(&mut f, "x".repeat(*max));
            if f.id == long {
                f.id = "y".repeat(1024);
            }
            s.insert_failure(&f).await.unwrap();
        }
        for (i, (_, max, set)) in EVENT_FIELDS.iter().enumerate() {
            let mut e = event(&format!("e{i}"), "f");
            set(&mut e, "x".repeat(*max));
            s.insert_failure_event(&e).await.unwrap();
        }
        for (i, (_, max, set)) in LESSON_FIELDS.iter().enumerate() {
            let mut l = lesson(&format!("l{i}"), "f");
            set(&mut l, "x".repeat(*max));
            s.insert_lesson(&l).await.unwrap();
        }
        let mut l = lesson("paths", "f");
        l.paths = vec!["a".into(); 32];
        s.insert_lesson(&l).await.unwrap();
    }
    let mut board = Snapshot::default();
    let mut l = lesson("l", "f");
    l.paths = vec!["a".into(); 33];
    board.lessons.push(l);
    refused_everywhere("failure_paths", &[("paths".to_owned(), board)]).await;
}

#[tokio::test]
async fn u0000_is_refused_in_every_text_field() {
    refused_everywhere("failure_nul", &with_each_field(|_| vec!["a\0b".into()])).await;
}

/// Lessons and failures are shown to agents and in terminals.
#[tokio::test]
async fn control_characters_and_other_line_ends_are_refused() {
    let odd = [
        "a\rb",
        "a\u{1b}[2Jb",
        "a\u{2028}b",
        "a\u{2029}b",
        "a\u{85}b",
        "a\u{7f}",
    ];
    let values = |_| odd.map(str::to_owned).to_vec();
    refused_everywhere("failure_controls", &with_each_field(values)).await;
}

#[tokio::test]
async fn a_required_field_is_not_empty() {
    let boards: Vec<_> = with_each_field(|_| vec![String::new()])
        .into_iter()
        .filter(|(name, _)| !["start_commit", "fingerprint", "result"].contains(&name.as_str()))
        .collect();
    refused_everywhere("failure_empty", &boards).await;
    for place in Place::all("failure_optional") {
        let s = with_failure(&place).await;
        // `failure` leaves the commit and the fingerprint empty.
        let mut e = event("e", "f");
        e.result = String::new();
        s.insert_failure_event(&e).await.unwrap();
    }
}

#[tokio::test]
async fn a_lesson_starts_as_new_and_has_no_other_state_than_the_listed() {
    assert_eq!(lesson("l", "f").state, "new");
    let mut board = Snapshot::default();
    let mut l = lesson("l", "f");
    l.state = "done".into();
    board.lessons.push(l);
    refused_everywhere("failure_state", &[("state".to_owned(), board)]).await;
    for place in Place::all("failure_states") {
        let s = with_failure(&place).await;
        for state in ["new", "active", "parked"] {
            let mut l = lesson(state, "f");
            l.state = state.into();
            s.insert_lesson(&l).await.unwrap();
        }
    }
}

#[tokio::test]
async fn each_count_of_a_lesson_rises_by_one_and_stops_at_the_largest() {
    for place in Place::all("failure_counts") {
        let s = with_failure(&place).await;
        s.insert_lesson(&lesson("l", "f")).await.unwrap();
        assert!(s.count_lesson_shown("l").await.unwrap());
        assert!(s.count_lesson_shown("l").await.unwrap());
        assert!(s.count_lesson_failed_after("l").await.unwrap());
        let l = s.get_lesson("l").await.unwrap().unwrap();
        assert_eq!((l.times_shown, l.times_failed_after), (2, 1));
        assert!(!s.count_lesson_shown("none").await.unwrap());
        assert!(!s.count_lesson_failed_after("none").await.unwrap());

        let mut full = lesson("full", "f");
        full.times_shown = i64::MAX;
        full.times_failed_after = i64::MAX - 1;
        s.insert_lesson(&full).await.unwrap();
        for _ in 0..2 {
            assert!(s.count_lesson_shown("full").await.unwrap());
            assert!(s.count_lesson_failed_after("full").await.unwrap());
        }
        let l = s.get_lesson("full").await.unwrap().unwrap();
        assert_eq!((l.times_shown, l.times_failed_after), (i64::MAX, i64::MAX));
    }
}

#[tokio::test]
async fn a_board_with_only_an_event_or_only_a_lesson_is_not_empty() {
    let mut only_event = Snapshot::default();
    only_event.failure_events.push(event("e", "gone"));
    let mut only_lesson = Snapshot::default();
    only_lesson.lessons.push(lesson("l", "gone"));
    for (i, (board, says)) in [
        (only_event, "0 tasks and 0 notes, and 1 failure event"),
        (only_lesson, "0 tasks and 0 notes, and 1 lesson"),
    ]
    .into_iter()
    .enumerate()
    {
        for place in Place::all(&format!("failure_only_{i}")) {
            let s = place.store().await;
            s.restore(&board, 10).await.unwrap();
            match s.restore(&Snapshot::default(), 11).await {
                Err(Error::Refused { code, message }) => {
                    assert_eq!(code, "not_empty", "{}", place.name());
                    assert!(message.ends_with(says), "{message}");
                }
                other => panic!("{}: {other:?}", place.name()),
            }
        }
    }
}

#[tokio::test]
async fn a_restore_refuses_a_bad_event() {
    let mut board = Snapshot::default();
    let mut e = event("e", "f");
    e.what = "done".into();
    board.failure_events.push(e);
    refused_everywhere("failure_bad_event", &[("what".to_owned(), board)]).await;
}

/// Reading the events of one failure must not read those of all.
#[tokio::test]
async fn the_events_have_an_index_on_their_failure() {
    for place in Place::all("failure_index") {
        let s = place.store().await;
        // Fails if the index is not there.
        place
            .sql(&["DROP INDEX failure_events_failure".into()])
            .await;
        s.migrate().await.unwrap();
        place
            .sql(&["DROP INDEX failure_events_failure".into()])
            .await;
    }
}
