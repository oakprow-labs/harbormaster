//! Failure memory: the three tables, their store functions, an upgrade that keeps every
//! row, and a snapshot and restore that keep every record. Each test runs on every
//! database in `place`.

use crewlog::{Error, Failure, FailureEvent, FailureFile, Lesson, SCHEMA_NUMBER, Snapshot, Store};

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
    let mut f1 = Failure::new("f1", "t1", 2, "test", "ann", 100);
    f1.start_commit = "abc123".into();
    f1.fingerprint = "deadbeef".into();
    f1.summary = "a \"quoted\"\nsummary\twith \\ slash and é".into();
    f1.files = vec![
        FailureFile::new("src/a\"b\\c.rs", "hash\t1", 12),
        FailureFile::new("é\n", "hash2", 0),
    ];
    f1.parent = Some("f0".into());
    let mut f0 = Failure::new("f0", "t0", 1, "build", "bob", -5);
    f0.summary = String::new();

    let mut events = vec![
        FailureEvent::new("f1", 200, "solved", "bob", "fixed"),
        FailureEvent::new("f1", 100, "replayed", "ann", "same"),
        FailureEvent::new("f0", 50, "parked", "ann", "later"),
    ];
    events.sort_by(|a, b| {
        (&a.failure, a.time, &a.what, &a.by, &a.result)
            .cmp(&(&b.failure, b.time, &b.what, &b.by, &b.result))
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
    let mut l0 = Lesson::new("l0", "f0", "web", vec![], "");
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
            ("failure_events", "by", true),
            ("failure_events", "failure", true),
            ("failure_events", "result", true),
            ("failure_events", "time", false),
            ("failure_events", "what", true),
            ("failures", "claim_version", false),
            ("failures", "files", true),
            ("failures", "fingerprint", true),
            ("failures", "id", true),
            ("failures", "kind", true),
            ("failures", "parent", true),
            ("failures", "start_commit", true),
            ("failures", "summary", true),
            ("failures", "task", true),
            ("failures", "time", false),
            ("failures", "who", true),
            ("lessons", "failure", true),
            ("lessons", "id", true),
            ("lessons", "paths", true),
            ("lessons", "repository", true),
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

        let failure = Failure::new("f", "t1", 2, "test", "ann", 10);
        s.insert_failure(&failure).await.unwrap();
        let event = FailureEvent::new("f", 11, "rerun", "ann", "again");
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
        let mut first = Failure::new("f", "t", 1, "k", "ann", 1);
        first.summary = "first".into();
        let mut second = first.clone();
        second.summary = "second".into();
        s.insert_failure(&first).await.unwrap();
        s.insert_failure(&second).await.unwrap();
        assert_eq!(s.get_failure("f").await.unwrap().unwrap(), first);

        let mut first = Lesson::new("l", "f", "web", vec![], "first");
        first.state = "one".into();
        let mut second = first.clone();
        second.state = "two".into();
        s.insert_lesson(&first).await.unwrap();
        s.insert_lesson(&second).await.unwrap();
        assert_eq!(s.get_lesson("l").await.unwrap().unwrap(), first);
    }
}

#[tokio::test]
async fn bad_failures_events_and_lessons_are_refused_and_write_nothing() {
    for place in Place::all("failure_bad") {
        let s = place.store().await;
        let mut f = Failure::new("f", "t", 1, "k", "ann", 1);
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
            let e = FailureEvent::new("f", 2, what, "ann", "r");
            assert!(
                matches!(s.insert_failure_event(&e).await, Err(Error::Refused { .. })),
                "{what:?}"
            );
        }
        for what in ["replayed", "rerun", "solved", "proof", "parked"] {
            let e = FailureEvent::new("f", 2, what, "ann", "r");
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

        let mut f0 = Failure::new("nul", "t", 1, "k", "ann", 1);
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
    let mut failure = Failure::new("f", "t", 1, "k", "ann", 1);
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
            .push(Failure::new("f", "t", 1, "k", "ann", 1));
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
