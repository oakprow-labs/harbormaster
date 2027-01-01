//! The backup file: what is written, what is read back, and every refusal.

use crewlog::{
    Failure, FailureEvent, FailureFile, Lesson, Link, Note, RepoLimit, Snapshot, Store, Task,
    TaskEnd, connect,
};
use harbormaster::backup::{self, Backup, Error};

/// A whole file as `0.2.0-alpha.2` writes it, spelled out so that a change to the format is
/// noticed. Its checksum was worked out by another program.
const FILE: &str = concat!(
    r#"{"backup":{"format":1,"schema":2,"made_by":"0.2.0-alpha.2","taken_at":1767000500}}"#,
    "\n",
    r#"{"task":{"id":"t1","title":"sort mail","state":"claimed","owner":"ann","version":3,"#,
    r#""lease_until":1766967300,"repo":"org/app","assignee":"pc","created_by":"lead","#,
    r#""created_at":1766966000,"updated_at":1766966300,"brief":"Run it.\nThen fix it."}}"#,
    "\n",
    r#"{"task":{"id":"t2","title":"é \"quoted\"","state":"open","owner":null,"version":0,"#,
    r#""lease_until":null,"repo":null,"assignee":null,"created_by":null,"#,
    r#""created_at":null,"updated_at":null,"brief":null}}"#,
    "\n",
    r#"{"note":{"id":"n1","ts":-5,"author":"ann","kind":"observation","body":"a\\b\r\n\u0000","#,
    r#""task":"t1","received_at":1766966100}}"#,
    "\n",
    r#"{"note":{"id":"t1","ts":7,"author":"","kind":"","body":"","task":null,"#,
    r#""received_at":null}}"#,
    "\n",
    r#"{"end":{"tasks":2,"notes":2,"checksum":"58ebc4df552c5679"}}"#,
    "\n",
);
/// The same board with two limits, as a build with schema 3 writes it.
const WITH_LIMITS: &str = concat!(
    r#"{"backup":{"format":1,"schema":3,"made_by":"0.2.0-alpha.3","taken_at":1767000500}}"#,
    "\n",
    r#"{"task":{"id":"t1","title":"sort mail","state":"claimed","owner":"ann","version":3,"#,
    r#""lease_until":1766967300,"repo":"org/app","assignee":"pc","created_by":"lead","#,
    r#""created_at":1766966000,"updated_at":1766966300,"brief":"Run it.\nThen fix it."}}"#,
    "\n",
    r#"{"task":{"id":"t2","title":"é \"quoted\"","state":"open","owner":null,"version":0,"#,
    r#""lease_until":null,"repo":null,"assignee":null,"created_by":null,"#,
    r#""created_at":null,"updated_at":null,"brief":null}}"#,
    "\n",
    r#"{"note":{"id":"n1","ts":-5,"author":"ann","kind":"observation","body":"a\\b\r\n\u0000","#,
    r#""task":"t1","received_at":1766966100}}"#,
    "\n",
    r#"{"note":{"id":"t1","ts":7,"author":"","kind":"","body":"","task":null,"#,
    r#""received_at":null}}"#,
    "\n",
    r#"{"repo_limit":{"repo":"org/app","max_claims":3}}"#,
    "\n",
    r#"{"repo_limit":{"repo":"web","max_claims":0}}"#,
    "\n",
    r#"{"end":{"tasks":2,"notes":2,"repo_limits":2,"checksum":"2ba8a2f24d7af5aa"}}"#,
    "\n",
);
/// The same board with links as well, as this version writes it.
const WITH_LINKS: &str = concat!(
    r#"{"backup":{"format":1,"schema":4,"made_by":"0.2.0-alpha.3","taken_at":1767000500}}"#,
    "\n",
    r#"{"task":{"id":"t1","title":"sort mail","state":"claimed","owner":"ann","version":3,"#,
    r#""lease_until":1766967300,"repo":"org/app","assignee":"pc","created_by":"lead","#,
    r#""created_at":1766966000,"updated_at":1766966300,"brief":"Run it.\nThen fix it.","#,
    r#""blocked_by":[]}}"#,
    "\n",
    r#"{"task":{"id":"t2","title":"é \"quoted\"","state":"open","owner":null,"version":0,"#,
    r#""lease_until":null,"repo":null,"assignee":null,"created_by":null,"#,
    r#""created_at":null,"updated_at":null,"brief":null,"blocked_by":["gone","t1"]}}"#,
    "\n",
    r#"{"note":{"id":"n1","ts":-5,"author":"ann","kind":"observation","body":"a\\b\r\n\u0000","#,
    r#""task":"t1","received_at":1766966100}}"#,
    "\n",
    r#"{"note":{"id":"t1","ts":7,"author":"","kind":"","body":"","task":null,"#,
    r#""received_at":null}}"#,
    "\n",
    r#"{"repo_limit":{"repo":"org/app","max_claims":3}}"#,
    "\n",
    r#"{"repo_limit":{"repo":"web","max_claims":0}}"#,
    "\n",
    r#"{"end":{"tasks":2,"notes":2,"repo_limits":2,"checksum":"f5b2528841d102d9"}}"#,
    "\n",
);
const TAKEN_AT: i64 = 1_767_000_500;
/// The highest version in a file: above it there would be no room for more claims, and
/// some programs that read JSON would round it.
const HIGHEST: i64 = 9_007_199_254_740_992;

/// What `FILE` holds. The first task and the first note have every column set.
fn board() -> Snapshot {
    let text = |v: &str| Some(v.to_owned());
    let mut full = Task::new("t1", "sort mail");
    full.state = "claimed".into();
    full.owner = text("ann");
    full.version = 3;
    full.lease_until = Some(1_766_967_300);
    full.repo = text("org/app");
    full.assignee = text("pc");
    full.created_by = text("lead");
    full.created_at = Some(1_766_966_000);
    full.updated_at = Some(1_766_966_300);
    full.brief = text("Run it.\nThen fix it.");
    let mut under_claim = Note::new("n1", -5, "ann", "observation", "a\\b\r\n\0");
    under_claim.task = text("t1");
    under_claim.received_at = Some(1_766_966_100);

    let mut board = Snapshot::default();
    board.tasks.extend([full, Task::new("t2", "é \"quoted\"")]);
    board
        .notes
        .extend([under_claim, Note::new("t1", 7, "", "", "")]);
    board
}

/// What `WITH_LIMITS` holds.
fn board_with_limits() -> Snapshot {
    let mut board = board();
    board
        .repo_limits
        .extend([RepoLimit::new("org/app", 3), RepoLimit::new("web", 0)]);
    board
}

/// What `WITH_LINKS` holds.
fn board_with_links() -> Snapshot {
    let mut board = board_with_limits();
    board
        .links
        .extend([Link::new("t2", "gone"), Link::new("t2", "t1")]);
    board
}

/// What `with_ends_file` holds.
fn board_with_ends() -> Snapshot {
    let mut board = board_with_links();
    let mut failed = TaskEnd::new("t1", 2, "failed");
    failed.owner = Some("ann".into());
    failed.ended_at = Some(1_766_966_400);
    board
        .task_ends
        .extend([TaskEnd::new("gone", 1, "cancelled"), failed]);
    board
}

/// The same board with records of ended tasks as well, as this version writes it.
fn with_ends_file() -> String {
    let header = format!(
        r#"{{"backup":{{"format":1,"schema":7,"made_by":"{}","taken_at":1767000500}}}}"#,
        env!("CARGO_PKG_VERSION")
    );
    let mut lines = rows_of(WITH_LINKS);
    lines[0] = &header;
    lines.extend([
        r#"{"task_end":{"task":"gone","version":1,"state":"cancelled","owner":null,"ended_at":null}}"#,
        r#"{"task_end":{"task":"t1","version":2,"state":"failed","owner":"ann","ended_at":1766966400}}"#,
    ]);
    sealed_with(
        &lines,
        r#""tasks":2,"notes":2,"repo_limits":2,"task_ends":2,"failures":0,"failure_events":0,"lessons":0"#,
    )
}

fn written(board: &Snapshot) -> String {
    backup::lines(board, TAKEN_AT).map(Result::unwrap).collect()
}

fn read(text: impl AsRef<[u8]>) -> Result<Backup, Error> {
    backup::read(text.as_ref())
}

/// The file with `lines` before its end, which has the right checksum for them, so that
/// a test meets the refusal it is about.
fn sealed(lines: &[&str], tasks: usize, notes: usize) -> String {
    sealed_with(lines, &format!(r#""tasks":{tasks},"notes":{notes}"#))
}

/// `sealed` with these `counts` in the last line.
fn sealed_with(lines: &[&str], counts: &str) -> String {
    let mut text = lines.join("\n") + "\n";
    let mut sum: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        sum = (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    text += &format!("{{\"end\":{{{counts},\"checksum\":\"{sum:016x}\"}}}}\n");
    text
}

/// The lines of `FILE` without the last.
fn rows() -> Vec<&'static str> {
    rows_of(FILE)
}

fn rows_of(file: &'static str) -> Vec<&'static str> {
    let mut lines: Vec<_> = file.lines().collect();
    lines.pop();
    lines
}

fn bad_line(text: &str) -> (usize, String) {
    match read(text) {
        Err(Error::BadLine { line, reason }) => (line, reason),
        other => panic!("expected a bad line, got {other:?}"),
    }
}

#[test]
fn a_known_file_is_read() {
    let backup = read(FILE).unwrap();
    assert_eq!(backup.made_by, "0.2.0-alpha.2");
    assert_eq!(backup.taken_at, TAKEN_AT);
    assert_eq!(backup.snapshot, board());

    let backup = read(WITH_LIMITS).unwrap();
    assert_eq!(backup.made_by, "0.2.0-alpha.3");
    assert_eq!(backup.snapshot, board_with_limits());

    assert_eq!(read(WITH_LINKS).unwrap().snapshot, board_with_links());
}

#[test]
fn a_board_is_written_as_the_known_file() {
    let header = format!(
        r#"{{"backup":{{"format":1,"schema":7,"made_by":"{}","taken_at":1767000500}}}}"#,
        env!("CARGO_PKG_VERSION")
    );
    let mut lines = rows_of(WITH_LINKS);
    lines[0] = &header;
    let counts = r#""tasks":2,"notes":2,"repo_limits":2,"task_ends":0,"failures":0,"failure_events":0,"lessons":0"#;
    let file = sealed_with(&lines, counts);
    assert_eq!(written(&board_with_links()), file);

    // A task that was deleted by hand has no line that could hold its links.
    let mut left = board_with_links();
    left.links.insert(0, Link::new("t0", "t1"));
    assert_eq!(written(&left), file);
}

/// Such a file has no `task_ends` in its last line.
#[test]
fn a_known_file_from_before_the_records_is_still_read() {
    let header = r#"{"backup":{"format":1,"schema":5,"made_by":"9","taken_at":1767000500}}"#;
    let mut lines = rows_of(WITH_LINKS);
    lines[0] = header;
    let counts = r#""tasks":2,"notes":2,"repo_limits":2"#;
    let backup = read(sealed_with(&lines, counts)).unwrap();
    assert_eq!(backup.snapshot, board_with_links());
}

#[test]
fn what_is_written_is_read_back() {
    let mut odd = Snapshot::default();
    for (i, body) in ["\r\n", "\u{2028}\u{7f}\u{1b}", "\u{10ffff}", "{\"end\":1}"]
        .into_iter()
        .enumerate()
    {
        odd.notes
            .push(Note::new(format!("n{i}"), i64::MIN, "", "", body));
        let mut task = Task::new(format!("t{i}"), body);
        task.version = HIGHEST;
        odd.tasks.push(task);
    }
    for board in [
        Snapshot::default(),
        board_with_limits(),
        board_with_links(),
        board_with_ends(),
        odd,
    ] {
        let text = written(&board);
        let rows =
            board.tasks.len() + board.notes.len() + board.repo_limits.len() + board.task_ends.len();
        assert_eq!(text.matches('\n').count(), rows + 2);
        let backup = read(&text).unwrap();
        assert_eq!(backup.made_by, env!("CARGO_PKG_VERSION"));
        assert_eq!(backup.taken_at, TAKEN_AT);
        assert_eq!(backup.snapshot, board);
    }
}

#[tokio::test]
async fn a_board_from_a_database_is_read_back() {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    db.insert_task("t", "work", 10).await.unwrap();
    assert!(db.claim_task_leased("t", "ann", 0, 20, 30).await.unwrap());
    let note = Note::new("n", 5, "ann", "handoff", "half done");
    assert!(
        db.insert_note_fenced(&note, "t", "ann", 1, 21)
            .await
            .unwrap()
    );
    assert!(db.finish_task("t", "ann", 1, 22, "failed").await.unwrap());
    assert!(db.reopen_task("t", 1, 23).await.unwrap());
    let snapshot = db.snapshot().await.unwrap();
    assert_eq!((snapshot.tasks.len(), snapshot.notes.len()), (1, 1));
    assert_eq!(snapshot.task_ends.len(), 1);
    assert_eq!(read(written(&snapshot)).unwrap().snapshot, snapshot);
}

/// The names of a struct's fields, from its `{:#?}` form.
fn field_names(debug: &str) -> Vec<&str> {
    debug
        .lines()
        .filter_map(|l| l.strip_prefix("    "))
        .filter(|l| !l.starts_with(' '))
        .filter_map(|l| l.split_once(": "))
        .map(|(name, _)| name)
        .collect()
}

/// `crewlog/tests/snapshot.rs` checks that the structs have every column of the database.
/// Here every field of the structs must be in the file, under its own name and not null.
#[test]
fn the_file_leaves_out_no_field() {
    let mut ends = board_with_ends();
    // The first record has no owner and no time.
    ends.task_ends.remove(0);
    for board in [board_with_limits(), board_with_links(), ends] {
        let text = written(&board);
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let mut rows = vec![
            (&lines[1]["task"], format!("{:#?}", board.tasks[0])),
            (&lines[3]["note"], format!("{:#?}", board.notes[0])),
            (
                &lines[5]["repo_limit"],
                format!("{:#?}", board.repo_limits[0]),
            ),
        ];
        if let Some(end) = board.task_ends.first() {
            rows.push((&lines[7]["task_end"], format!("{end:#?}")));
        }
        for (row, debug) in rows {
            let row = row.as_object().unwrap();
            let mut fields = field_names(&debug);
            fields.sort_unstable();
            let mut keys: Vec<_> = row.keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(keys, fields);
            assert!(row.values().all(|v| !v.is_null()), "{row:?}");
        }
    }
}

#[test]
fn a_file_cut_at_any_byte_is_refused() {
    for file in [FILE, WITH_LIMITS, WITH_LINKS] {
        for end in 0..file.len() {
            let result = read(&file.as_bytes()[..end]);
            assert!(
                matches!(result, Err(Error::CutOff)),
                "cut at {end}: {result:?}"
            );
        }
    }
}

#[test]
fn a_file_with_any_one_byte_changed_is_refused() {
    for file in [FILE, WITH_LIMITS, WITH_LINKS] {
        for at in 0..file.len() {
            for flip in [0x01, 0x20, 0x80] {
                let mut bytes = file.as_bytes().to_vec();
                bytes[at] ^= flip;
                assert!(read(&bytes).is_err(), "byte {at} changed by {flip:#x}");
            }
        }
    }
}

#[test]
fn swapped_rows_are_damage() {
    let mut lines: Vec<_> = FILE.lines().collect();
    lines.swap(1, 2);
    let e = read(lines.join("\n") + "\n").unwrap_err();
    assert!(matches!(e, Error::Checksum), "{e:?}");
}

#[test]
fn a_changed_letter_is_damage() {
    let e = read(FILE.replace("sort mail", "sort nail")).unwrap_err();
    assert!(matches!(e, Error::Checksum), "{e:?}");
    assert_eq!(
        e.to_string(),
        "the backup is damaged: its contents do not match its checksum"
    );
    let e = read(FILE.replace("58ebc4df552c5679", "58EBC4DF552C5679")).unwrap_err();
    assert!(matches!(e, Error::Checksum), "{e:?}");
}

#[test]
fn a_missing_row_is_noticed() {
    let mut lines: Vec<_> = FILE.lines().collect();
    lines.remove(2);
    let e = read(lines.join("\n") + "\n").unwrap_err();
    assert_eq!(
        e.to_string(),
        "the backup should have 2 tasks and 2 notes, but has 1 and 2"
    );
    for (tasks, notes) in [(0, 2), (1, 2), (3, 2), (2, 0), (2, 1), (2, 3)] {
        let e = read(sealed(&rows(), tasks, notes)).unwrap_err();
        assert!(matches!(e, Error::Count { .. }), "{e:?}");
    }
}

#[test]
fn a_missing_limit_is_noticed() {
    let rows = rows_of(WITH_LIMITS);
    for (stated, says) in [
        (1, "the backup should have 1 repo limits, but has 2"),
        (3, "the backup should have 3 repo limits, but has 2"),
    ] {
        let counts = format!(r#""tasks":2,"notes":2,"repo_limits":{stated}"#);
        let e = read(sealed_with(&rows, &counts)).unwrap_err();
        assert!(
            matches!(e, Error::RepoLimitCount { stated: s, found: 2 } if s == stated),
            "{e:?}"
        );
        assert_eq!(e.to_string(), says);
    }
    let e = read(sealed(&rows, 2, 2)).unwrap_err();
    assert!(
        matches!(e, Error::RepoLimitCount { stated: 0, .. }),
        "{e:?}"
    );
}

#[test]
fn a_second_limit_for_a_repo_is_refused() {
    let mut lines = rows_of(WITH_LIMITS);
    lines.push(lines[6]);
    let counts = r#""tasks":2,"notes":2,"repo_limits":3"#;
    let (line, reason) = bad_line(&sealed_with(&lines, counts));
    assert_eq!(line, 8);
    assert_eq!(reason, "a second limit for the repo \"web\"");
}

#[test]
fn crlf_line_endings_are_refused() {
    let e = read(FILE.replace('\n', "\r\n")).unwrap_err();
    assert!(matches!(e, Error::LineEndings), "{e:?}");
    assert!(e.to_string().contains("CRLF"), "{e}");
}

#[test]
fn an_unknown_field_is_refused_on_every_line() {
    for file in [WITH_LIMITS, WITH_LINKS] {
        for number in 1..=7 {
            let mut lines = rows_of(file);
            let changed = lines[number - 1].replacen("}}", r#","later":null}}"#, 1);
            lines[number - 1] = &changed;
            let (line, reason) = bad_line(&sealed(&lines, 2, 2));
            assert_eq!(line, number);
            assert!(reason.starts_with("unknown field `later`"), "{reason}");
            assert!(!reason.contains("column"), "{reason}");
        }
    }
    let end = FILE.replace(r#""tasks":2"#, r#""later":0,"tasks":2"#);
    assert_eq!(bad_line(&end).0, 6);
}

#[test]
fn a_bad_line_from_another_version_names_that_version() {
    let header = r#"{"backup":{"format":1,"schema":2,"made_by":"99.0.0","taken_at":0}}"#;
    let task = r#"{"limit":{"repo":"org/app"}}"#;
    let (line, reason) = bad_line(&sealed(&[header, task], 0, 0));
    assert_eq!(line, 2);
    assert!(reason.starts_with("unknown variant `limit`"), "{reason}");
    assert!(
        reason.contains("made by harbormaster \"99.0.0\""),
        "{reason}"
    );

    let own = header.replace("99.0.0", env!("CARGO_PKG_VERSION"));
    let (_, reason) = bad_line(&sealed(&[&own, task], 0, 0));
    assert!(!reason.contains("made by"), "{reason}");
}

#[test]
fn a_line_that_is_not_one_row_is_refused() {
    let task = r#"{"task":{"id":"a","title":"","state":"open","version":0},"note":{}}"#;
    let twice = r#"{"task":{"id":"a","id":"b","title":"","state":"open","version":0}}"#;
    let no_id = r#"{"task":{"title":"","state":"open","version":0}}"#;
    for line in ["", "{}", "[]", "\"end\"", "text", task, twice, no_id] {
        let text = sealed(&[rows()[0], line], 1, 0);
        assert_eq!(bad_line(&text).0, 2, "{line}");
    }
    let (line, reason) = bad_line(&sealed(&[rows()[0], rows()[0]], 0, 0));
    assert_eq!(line, 2);
    assert_eq!(reason, "a second `backup` line");
}

#[test]
fn a_repeated_id_is_refused() {
    let all = rows();
    for (row, id) in [(1, "t1"), (3, "n1")] {
        let mut lines = all.clone();
        lines.push(all[row]);
        match read(sealed(&lines, 3, 3)).unwrap_err() {
            Error::RepeatedId { line, id: found } => {
                assert_eq!((line, found.as_str()), (6, id));
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn anything_after_the_end_is_refused() {
    for rest in ["\n", " ", "x", FILE] {
        let e = read(format!("{FILE}{rest}")).unwrap_err();
        assert!(matches!(e, Error::AfterEnd), "{rest:?}: {e:?}");
    }
}

#[test]
fn only_format_1_is_read() {
    for found in [i64::MIN, 0, 2, i64::MAX] {
        let header = format!(r#"{{"backup":{{"format":{found},"shape":"unknown"}}}}"#);
        let e = read(sealed(&[&header], 0, 0)).unwrap_err();
        assert!(
            matches!(e, Error::Format { found: f } if f == found),
            "{e:?}"
        );
        assert_eq!(
            e.to_string(),
            format!("the backup has format {found}; this harbormaster reads format 1")
        );
    }
}

#[test]
fn a_schema_too_old_or_too_new_is_refused() {
    for (found, says) in [
        (i64::MIN, "knows 2 to 7"),
        (1, "knows 2 to 7"),
        (8, "knows 2 to 7; use a newer one"),
        (i64::MAX, "knows 2 to 7; use a newer one"),
    ] {
        // A newer header may have a field that this version does not know.
        let header = format!(
            r#"{{"backup":{{"format":1,"schema":{found},"made_by":"9","taken_at":0,"new":1}}}}"#
        );
        let e = read(sealed(&[&header], 0, 0)).unwrap_err();
        assert!(
            matches!(e, Error::Schema { found: f } if f == found),
            "{e:?}"
        );
        let said = e.to_string();
        assert!(said.starts_with(&format!("the backup has schema {found};")));
        assert!(said.ends_with(says), "{said}");
    }
    let none = r#"{"backup":{"format":1,"made_by":"9","taken_at":0}}"#;
    let (line, reason) = bad_line(&sealed(&[none], 0, 0));
    assert_eq!(line, 1);
    assert!(reason.starts_with("missing field `schema`"), "{reason}");
}

/// `0.2.0-alpha.2` does not know such a line and refuses it too.
#[test]
fn a_limit_in_a_file_with_schema_2_is_refused() {
    let limit = r#"{"repo_limit":{"repo":"web","max_claims":0}}"#;
    let counts = r#""tasks":0,"notes":0,"repo_limits":1"#;
    let (line, reason) = bad_line(&sealed_with(&[rows()[0], limit], counts));
    assert_eq!(line, 2);
    let says = "a board with schema 2 has no `repo_limit`";
    assert!(reason.starts_with(says), "{reason}");
}

fn task_blocked_by(blockers: &str) -> String {
    let start = r#"{"task":{"id":"t","title":"x","state":"open","version":0,"blocked_by":"#;
    format!("{start}{blockers}}}}}")
}

/// `0.2.0-alpha.2` does not know that field and refuses it too.
#[test]
fn blockers_in_a_file_with_schema_2_or_3_are_refused() {
    let task = task_blocked_by(r#"["a"]"#);
    for (file, schema) in [(FILE, 2), (WITH_LIMITS, 3)] {
        let (line, reason) = bad_line(&sealed(&[rows_of(file)[0], &task], 1, 0));
        assert_eq!(line, 2);
        let says = format!("a board with schema {schema} has no `blocked_by`");
        assert!(reason.starts_with(&says), "{reason}");
    }
    let file = sealed(&[rows_of(WITH_LINKS)[0], &task], 1, 0);
    assert_eq!(read(file).unwrap().snapshot.links, [Link::new("t", "a")]);
}

#[test]
fn a_blocker_that_a_task_names_twice_is_refused() {
    let task = task_blocked_by(r#"["a","b","a"]"#);
    let (line, reason) = bad_line(&sealed(&[rows_of(WITH_LINKS)[0], &task], 1, 0));
    assert_eq!(line, 2);
    assert_eq!(reason, r#"`blocked_by` has "a" twice"#);
}

/// As `set_repo_limit` refuses it. A limit of 0 pauses the repo.
#[test]
fn a_limit_below_0_is_refused() {
    let file = |max: i64| {
        let limit = format!(r#"{{"repo_limit":{{"repo":"web","max_claims":{max}}}}}"#);
        let counts = r#""tasks":0,"notes":0,"repo_limits":1"#;
        sealed_with(&[rows_of(WITH_LIMITS)[0], &limit], counts)
    };
    for max in [0, 1] {
        let limits = read(file(max)).unwrap().snapshot.repo_limits;
        assert_eq!(limits, [RepoLimit::new("web", max)]);
    }
    for max in [-1, i64::MIN] {
        let (line, reason) = bad_line(&file(max));
        assert_eq!(line, 2);
        assert_eq!(reason, format!("`max_claims` must be 0 or more, not {max}"));
    }
}

/// A restore makes a version of the time, so a time that gives too high a one is refused
/// as well.
#[test]
fn a_version_or_time_that_leaves_no_room_for_claims_is_refused() {
    let file = |taken_at: i64, version: i64| {
        let header = format!(
            r#"{{"backup":{{"format":1,"schema":2,"made_by":"9","taken_at":{taken_at}}}}}"#
        );
        let task =
            format!(r#"{{"task":{{"id":"t","title":"x","state":"open","version":{version}}}}}"#);
        sealed(&[&header, &task], 1, 0)
    };
    let latest = HIGHEST / 1000;
    let backup = read(file(latest, HIGHEST)).unwrap();
    assert_eq!(backup.taken_at, latest);
    assert_eq!(backup.snapshot.tasks[0].version, HIGHEST);
    for (taken_at, version, line, says) in [
        (latest + 1, 0, 1, "`taken_at` is too high"),
        (i64::MAX, 0, 1, "`taken_at` is too high"),
        (5, HIGHEST + 1, 2, "`version` is too high"),
        (5, i64::MAX, 2, "`version` is too high"),
    ] {
        let (found, reason) = bad_line(&file(taken_at, version));
        assert_eq!(found, line, "{taken_at} {version}: {reason}");
        assert!(reason.contains(says), "{reason}");
    }
}

#[test]
fn a_known_file_with_records_of_ended_tasks_is_written_and_read() {
    let file = with_ends_file();
    assert_eq!(written(&board_with_ends()), file);
    assert_eq!(read(file).unwrap().snapshot, board_with_ends());
}

/// A file from before schema number 6 is read without records, and has no line for one.
#[test]
fn a_record_in_a_file_with_an_older_schema_is_refused() {
    let line = r#"{"task_end":{"task":"t","version":1,"state":"failed"}}"#;
    let counts = r#""tasks":0,"notes":0,"task_ends":1"#;
    for (schema, header) in (2..=5).map(|n| {
        let header =
            format!(r#"{{"backup":{{"format":1,"schema":{n},"made_by":"9","taken_at":0}}}}"#);
        (n, header)
    }) {
        let (number, reason) = bad_line(&sealed_with(&[&header, line], counts));
        assert_eq!(number, 2);
        let says = format!("a board with schema {schema} has no `task_end`");
        assert!(reason.starts_with(&says), "{reason}");
    }
    for file in [FILE, WITH_LIMITS, WITH_LINKS] {
        assert!(read(file).unwrap().snapshot.task_ends.is_empty());
    }
}

#[test]
fn a_missing_record_is_noticed() {
    let file = with_ends_file();
    let mut rows: Vec<_> = file.lines().collect();
    rows.pop();
    for stated in [0, 1, 3] {
        let counts = format!(r#""tasks":2,"notes":2,"repo_limits":2,"task_ends":{stated}"#);
        let e = read(sealed_with(&rows, &counts)).unwrap_err();
        assert!(
            matches!(e, Error::TaskEndCount { stated: s, found: 2 } if s == stated),
            "{e:?}"
        );
        assert_eq!(
            e.to_string(),
            format!("the backup should have {stated} records of ended tasks, but has 2")
        );
    }
}

#[test]
fn a_repeated_record_or_one_with_too_high_a_version_is_refused() {
    let header = r#"{"backup":{"format":1,"schema":6,"made_by":"9","taken_at":0}}"#;
    let line = |version: i64| {
        format!(r#"{{"task_end":{{"task":"t","version":{version},"state":"failed"}}}}"#)
    };
    let counts = r#""tasks":0,"notes":0,"task_ends":2"#;
    let (one, two) = (line(1), line(2));
    let board = read(sealed_with(&[header, &one, &two], counts)).unwrap();
    assert_eq!(board.snapshot.task_ends.len(), 2);

    let (number, reason) = bad_line(&sealed_with(&[header, &one, &one], counts));
    assert_eq!(number, 3);
    assert!(
        reason.starts_with("a second `task_end` for the task \"t\" at version 1"),
        "{reason}"
    );
    let (number, reason) = bad_line(&sealed_with(&[header, &line(HIGHEST + 1)], counts));
    assert_eq!(number, 2);
    assert!(reason.contains("`version` is too high"), "{reason}");
}

#[test]
fn records_of_two_tasks_at_the_same_version_are_kept_apart() {
    let header = r#"{"backup":{"format":1,"schema":6,"made_by":"9","taken_at":0}}"#;
    let line =
        |task: &str| format!(r#"{{"task_end":{{"task":"{task}","version":1,"state":"failed"}}}}"#);
    let counts = r#""tasks":0,"notes":0,"task_ends":2"#;
    let (one, two) = (line("t"), line("u"));
    let board = read(sealed_with(&[header, &one, &two], counts)).unwrap();
    assert_eq!(
        board.snapshot.task_ends,
        [
            TaskEnd::new("t", 1, "failed"),
            TaskEnd::new("u", 1, "failed")
        ]
    );
}

#[test]
fn a_record_of_an_ended_task_at_the_highest_version_is_read() {
    let header = r#"{"backup":{"format":1,"schema":6,"made_by":"9","taken_at":0}}"#;
    let line = format!(r#"{{"task_end":{{"task":"t","version":{HIGHEST},"state":"failed"}}}}"#);
    let counts = r#""tasks":0,"notes":0,"task_ends":1"#;
    let board = read(sealed_with(&[header, &line], counts)).unwrap();
    assert_eq!(
        board.snapshot.task_ends,
        [TaskEnd::new("t", HIGHEST, "failed")]
    );
}

#[test]
fn another_file_is_not_a_backup() {
    let no_header = &FILE[FILE.find('\n').unwrap() + 1..];
    for text in [
        "\n",
        "hello",
        "hello\r\n",
        "hello\n",
        "{\"a\":1}",
        "{}\n",
        "{\"backup\":{}}\n",
        "{\"backup\":{\"format\":\"1\"}}\n",
        "\u{feff}{\"backup\":{\"format\":1}}\n",
        no_header,
    ] {
        let e = read(text).unwrap_err();
        assert!(matches!(e, Error::NotABackup), "{text:?}: {e:?}");
    }
}

/// Files from before a column existed do not have it.
#[test]
fn a_column_that_can_be_empty_may_be_missing() {
    let task = r#"{"task":{"id":"t","title":"x","state":"open","version":0}}"#;
    let note = r#"{"note":{"id":"n","ts":1,"author":"a","kind":"k","body":"b"}}"#;
    for file in [FILE, WITH_LINKS] {
        let board = read(sealed(&[rows_of(file)[0], task, note], 1, 1)).unwrap();
        assert_eq!(board.snapshot.tasks, [Task::new("t", "x")]);
        assert_eq!(board.snapshot.notes, [Note::new("n", 1, "a", "k", "b")]);
        assert!(board.snapshot.links.is_empty());
    }
}

/// An older build refuses the file by its schema number.
#[test]
fn a_cancelled_task_goes_through_a_backup() {
    let mut board = board_with_links();
    board.tasks[1].state = "cancelled".into();
    assert_eq!(read(written(&board).as_bytes()).unwrap().snapshot, board);
}

/// A board with failure memory, as this version writes it.
fn board_with_failures() -> Snapshot {
    let mut board = board_with_ends();
    let mut failure = Failure::new("f1", "t1", 2, "test", "ann", 1_766_966_500, "x");
    failure.start_commit = "abc".into();
    failure.fingerprint = "deadbeef".into();
    failure.summary = "a \"quoted\"\nsummary".into();
    failure.files = vec![
        FailureFile::new("src/a.rs", "h1", 12),
        FailureFile::new("é", "h2", 0),
    ];
    failure.parent = Some("gone".into());
    let root = Failure::new("gone", "t1", 1, "build", "bob", 1, "broke");
    board.failures.extend([root, failure]);
    board.failure_events.extend([
        FailureEvent::new("e1", "f1", 10, "rerun", "bob", "ok"),
        FailureEvent::new("e2", "f1", 20, "replayed", "ann", "same"),
        FailureEvent::new("e3", "gone", 5, "parked", "ann", ""),
    ]);
    let mut lesson = Lesson::new(
        "l1",
        "f1",
        "org/app",
        vec!["src/a.rs".into(), "é".into()],
        "one\ntwo\nthree\nfour\nfive",
    );
    lesson.state = "active".into();
    lesson.times_shown = 3;
    lesson.times_failed_after = 1;
    lesson.test = Some("tests/a.rs::é".into());
    board.lessons.push(lesson);
    board
}

#[test]
fn failure_memory_is_written_and_read_back() {
    let board = board_with_failures();
    let text = written(&board);
    assert!(text.contains(r#""failure":{"id":"f1""#), "{text}");
    assert!(
        text.contains(r#""failure_event":{"id":"e1","failure":"f1""#),
        "{text}"
    );
    assert!(text.contains(r#""lesson":{"id":"l1""#), "{text}");
    assert!(text.contains(r#""test":"tests/a.rs::é""#), "{text}");
    assert!(
        text.contains(r#""failures":2,"failure_events":3,"lessons":1"#),
        "{text}"
    );
    let backup = read(&text).unwrap();
    assert_eq!(backup.made_by, env!("CARGO_PKG_VERSION"));
    assert_eq!(backup.taken_at, TAKEN_AT);
    assert_eq!(backup.snapshot, board);
}

#[test]
fn failure_memory_in_a_file_with_an_older_schema_is_refused() {
    let failure = r#"{"failure":{"id":"f","task":"t","claim_version":1,"kind":"k","author":"ann","ts":1,"start_commit":"","fingerprint":"","summary":"s","files":[],"parent":null}}"#;
    let event = r#"{"failure_event":{"id":"e","failure":"f","ts":1,"what":"replayed","author":"ann","result":""}}"#;
    let lesson = r#"{"lesson":{"id":"l","failure":"f","repo":"r","paths":[],"text":"x","state":"new","times_shown":0,"times_failed_after":0}}"#;
    let cases = [
        (failure, "failure"),
        (event, "failure_event"),
        (lesson, "lesson"),
    ];
    for (line, kind) in cases {
        for schema in 2..=6 {
            let header = format!(
                r#"{{"backup":{{"format":1,"schema":{schema},"made_by":"9","taken_at":0}}}}"#
            );
            let counts = r#""tasks":0,"notes":0,"failures":1,"failure_events":1,"lessons":1"#;
            let (number, reason) = bad_line(&sealed_with(&[&header, line], counts));
            assert_eq!(number, 2);
            let says = format!("a board with schema {schema} has no `{kind}`");
            assert!(reason.starts_with(&says), "{reason}");
        }
    }
}

#[test]
fn bad_failure_memory_rows_are_refused() {
    let header = r#"{"backup":{"format":1,"schema":7,"made_by":"9","taken_at":0}}"#;
    let long_summary = format!(
        r#"{{"failure":{{"id":"f","task":"t","claim_version":1,"kind":"k","author":"ann","ts":1,"start_commit":"","fingerprint":"","summary":"{}","files":[],"parent":null}}}}"#,
        "x".repeat(1025)
    );
    let counts = r#""tasks":0,"notes":0,"failures":1"#;
    let (number, reason) = bad_line(&sealed_with(&[header, &long_summary], counts));
    assert_eq!(number, 2);
    assert!(
        reason.contains("`summary` must be at most 1024 bytes"),
        "{reason}"
    );

    let bad_event = r#"{"failure_event":{"id":"e","failure":"f","ts":1,"what":"done","author":"ann","result":""}}"#;
    let counts = r#""tasks":0,"notes":0,"failure_events":1"#;
    let (number, reason) = bad_line(&sealed_with(&[header, bad_event], counts));
    assert_eq!(number, 2);
    assert!(reason.contains("`what` must be one of"), "{reason}");

    let long_lesson = format!(
        r#"{{"lesson":{{"id":"l","failure":"f","repo":"r","paths":[],"text":"{}","state":"new","times_shown":0,"times_failed_after":0}}}}"#,
        "a\\nb\\nc\\nd\\ne\\nf"
    );
    let counts = r#""tasks":0,"notes":0,"lessons":1"#;
    let (number, reason) = bad_line(&sealed_with(&[header, &long_lesson], counts));
    assert_eq!(number, 2);
    assert!(
        reason.contains("`text` must have at most 5 lines"),
        "{reason}"
    );
}

/// An event, like a note, is stored by its id, so a file cannot have one twice.
#[test]
fn a_repeated_event_id_is_refused() {
    let header = r#"{"backup":{"format":1,"schema":7,"made_by":"9","taken_at":0}}"#;
    let event = r#"{"failure_event":{"id":"e","failure":"f","ts":1,"what":"rerun","author":"ann","result":""}}"#;
    let counts = r#""tasks":0,"notes":0,"failure_events":2"#;
    let file = sealed_with(&[header, event, event], counts);
    match read(&file) {
        Err(Error::RepeatedId { line: 3, id }) => assert_eq!(id, "e"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_wrong_count_of_failure_memory_is_refused() {
    let text = written(&board_with_failures());
    let lines: Vec<_> = text.lines().collect();
    let lines = &lines[..lines.len() - 1];
    let counts = |failures, events, lessons| {
        format!(
            r#""tasks":2,"notes":2,"repo_limits":2,"task_ends":2,"failures":{failures},"failure_events":{events},"lessons":{lessons}"#
        )
    };
    read(sealed_with(lines, &counts(2, 3, 1))).unwrap();
    for stated in [0, 1, 3] {
        let e = read(sealed_with(lines, &counts(stated, 3, 1))).unwrap_err();
        assert!(
            matches!(e, Error::FailureCount { stated: s, found: 2 } if s == stated),
            "{e:?}"
        );
    }
    for stated in [0, 2, 4] {
        let e = read(sealed_with(lines, &counts(2, stated, 1))).unwrap_err();
        assert!(
            matches!(e, Error::FailureEventCount { stated: s, found: 3 } if s == stated),
            "{e:?}"
        );
    }
    for stated in [0, 2] {
        let e = read(sealed_with(lines, &counts(2, 3, stated))).unwrap_err();
        assert!(
            matches!(e, Error::LessonCount { stated: s, found: 1 } if s == stated),
            "{e:?}"
        );
    }
}

#[test]
fn a_repeated_failure_or_lesson_id_is_refused() {
    let header = r#"{"backup":{"format":1,"schema":7,"made_by":"9","taken_at":0}}"#;
    let failure = r#"{"failure":{"id":"f","task":"t","claim_version":1,"kind":"k","author":"ann","ts":1,"start_commit":"","fingerprint":"","summary":"s","files":[],"parent":null}}"#;
    let lesson = r#"{"lesson":{"id":"l","failure":"f","repo":"r","paths":[],"text":"x","state":"new","times_shown":0,"times_failed_after":0}}"#;
    for (line, counts, repeated) in [
        (failure, r#""tasks":0,"notes":0,"failures":2"#, "f"),
        (lesson, r#""tasks":0,"notes":0,"lessons":2"#, "l"),
    ] {
        match read(sealed_with(&[header, line, line], counts)) {
            Err(Error::RepeatedId { line: 3, id }) => assert_eq!(id, repeated),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_refused_failure_memory_row_is_named() {
    let header = r#"{"backup":{"format":1,"schema":7,"made_by":"9","taken_at":0}}"#;
    let lesson = r#"{"lesson":{"id":"l7","failure":"f","repo":"r","paths":[],"text":"x","state":"done","times_shown":0,"times_failed_after":0}}"#;
    let counts = r#""tasks":0,"notes":0,"lessons":1"#;
    let (_, reason) = bad_line(&sealed_with(&[header, lesson], counts));
    assert!(reason.starts_with("lesson l7: "), "{reason}");
}

/// A task that waits for another is stored as `open`, with its links; `waiting` is only
/// what a reader works out. A file that names it as a state is refused.
#[test]
fn a_task_that_is_waiting_is_refused_in_a_file() {
    let free = r#"{"task":{"id":"t","title":"x","state":"waiting","version":0}}"#;
    let blocked =
        r#"{"task":{"id":"t","title":"x","state":"waiting","version":0,"blocked_by":["a"]}}"#;
    let links_header = rows_of(WITH_LINKS)[0];
    for (header, task) in [(rows()[0], free), (links_header, blocked)] {
        let (line, reason) = bad_line(&sealed(&[header, task], 1, 0));
        assert_eq!(line, 2, "{task}");
        assert_eq!(
            reason,
            "the task \"t\" has the state `waiting`, which is never stored"
        );
    }
}
