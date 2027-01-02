//! A lesson is shown only while the file of approved lessons has it as its writer sent it
//! (ADR 9011).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crewlog::{Db, Failure, Lesson, NewTask, Store, connect};
use harbormaster::lessons::MAX_BYTES;
use harbormaster::{Server, WriterQueue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

/// A server with a file of approved lessons in a directory that goes away with the test.
struct Board {
    db: Arc<Db>,
    addr: SocketAddr,
    dir: PathBuf,
}

impl Drop for Board {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Board {
    async fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("hm_lessons_{name}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = connect("turso://:memory:").await.unwrap();
        db.migrate().await.unwrap();
        db.create_task(&NewTask::new("t1", "x", "lead"), 1)
            .await
            .unwrap();
        db.insert_failure(&Failure::new("f1", "t1", 1, "failed", "pc/a", 2, "broke"))
            .await
            .unwrap();
        let db = Arc::new(db);
        let server = Server::bind("127.0.0.1:0", WriterQueue::new(Arc::clone(&db)))
            .await
            .unwrap()
            .with_lessons_file(Some(dir.join("approved")));
        let addr = server.local_addr();
        tokio::spawn(server.serve());
        Self { db, addr, dir }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("approved")
    }

    fn approve(&self, lines: impl AsRef<[u8]>) {
        std::fs::write(self.file(), lines).unwrap();
    }

    async fn propose(&self, lesson: &Lesson) {
        self.db.insert_lesson(lesson).await.unwrap();
    }

    async fn ask(&self, request: Value) -> Value {
        let (r, mut w) = TcpStream::connect(self.addr).await.unwrap().into_split();
        w.write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        let mut replies = BufReader::new(r);
        tokio::time::timeout(Duration::from_secs(20), replies.read_line(&mut line))
            .await
            .expect("a reply")
            .unwrap();
        serde_json::from_str(&line).unwrap()
    }

    /// The ids of the lessons that somebody who works on `repo` is shown.
    async fn shown(&self, repo: &str) -> Vec<String> {
        let reply = self.ask(json!({"op":"show_lessons","repo":repo})).await;
        let lessons = reply["lessons"].as_array();
        let lessons = lessons.unwrap_or_else(|| panic!("{reply}"));
        let ids = lessons.iter().map(|l| l["id"].as_str().unwrap().to_owned());
        ids.collect()
    }

    async fn times_shown(&self, id: &str) -> i64 {
        self.db.get_lesson(id).await.unwrap().unwrap().times_shown
    }

    /// The line that the command prints.
    async fn line(&self, id: &str) -> String {
        let args = ["approve-lesson".into(), self.addr.to_string(), id.into()];
        let out = tokio::task::spawn_blocking(move || {
            std::process::Command::new(env!("CARGO_BIN_EXE_harbormaster"))
                .args(args)
                .output()
                .unwrap()
        });
        let out = out.await.unwrap();
        assert!(out.status.success(), "{out:?}");
        let line = String::from_utf8(out.stdout).unwrap();
        assert_eq!(line.matches('\n').count(), 1, "{line:?}");
        assert!(line.ends_with('\n'), "{line:?}");
        line
    }
}

fn lesson(id: &str, text: &str) -> Lesson {
    let mut lesson = Lesson::new(id, "f1", "web", vec!["src/a.rs".into()], text);
    lesson.test = Some("login_waits".into());
    lesson
}

#[tokio::test(flavor = "multi_thread")]
async fn only_approved_unedited_lessons_are_live_and_each_showing_is_counted() {
    let board = Board::new("live").await;
    for (id, repo) in [("l1", "web"), ("l2", "web"), ("l3", "web"), ("l4", "api")] {
        let mut lesson = lesson(id, "check it");
        lesson.repo = repo.into();
        board.propose(&lesson).await;
    }
    let (one, two, four) = (
        board.line("l1").await,
        board.line("l2").await,
        board.line("l4").await,
    );
    board.approve(format!("{one}{two}{four}"));
    assert_eq!(board.shown("web").await, ["l1", "l2"]);
    assert_eq!(board.shown("api").await, ["l4"]);
    assert_eq!(board.shown("we").await, [""; 0]);

    board.approve(&two);
    assert_eq!(board.shown("web").await, ["l2"], "l1 has no line any more");
    for (id, times) in [("l1", 1), ("l2", 2), ("l3", 0), ("l4", 1)] {
        assert_eq!(board.times_shown(id).await, times, "{id}");
    }

    let reply = board.ask(json!({"op":"show_lessons","repo":"web"})).await;
    let whole = json!({"id":"l2","failure":"f1","repo":"web","paths":["src/a.rs"],
        "text":"check it","test":"login_waits","state":"new","times_shown":3,
        "times_failed_after":0});
    assert_eq!(reply, json!({"lessons":[whole]}));
}

/// Whoever approves a lesson reads all that a session is shown of it, and nothing can be
/// changed behind the line.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_that_differs_in_any_field_approves_nothing() {
    let board = Board::new("differs").await;
    board.propose(&lesson("l1", "check it")).await;
    board.propose(&lesson("L1", "check it")).await;
    let line = board.line("l1").await;
    let whole: Value = serde_json::from_str(&line).unwrap();
    let sent = json!({"id":"l1","failure":"f1","repo":"web","paths":["src/a.rs"],
        "text":"check it","test":"login_waits"});
    assert_eq!(whole, sent, "the line shows all that the writer chose");
    for (field, other) in [
        ("id", json!("l1 ")),
        ("failure", json!("f2")),
        ("repo", json!("api")),
        ("paths", json!([])),
        ("paths", json!(["src/a.rs", "src/b.rs"])),
        ("text", json!("check it ")),
        ("text", json!("Check it")),
        ("test", json!(null)),
        ("test", json!("other")),
    ] {
        let mut changed = whole.clone();
        changed[field] = other;
        board.approve(changed.to_string());
        for repo in ["web", "api"] {
            assert_eq!(board.shown(repo).await, [""; 0], "{changed}");
        }
    }
    for field in ["id", "failure", "repo", "paths", "text", "test"] {
        let mut lacks = whole.clone();
        lacks.as_object_mut().unwrap().remove(field);
        board.approve(lacks.to_string());
        assert_eq!(board.shown("web").await, [""; 0], "{lacks}");
    }
    board.approve(&line);
    assert_eq!(board.shown("web").await, ["l1"]);
    assert_eq!(board.times_shown("L1").await, 0);
}

/// A line has exactly the six fields of the lesson, even when `test` is null.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_with_another_field_or_no_test_approves_nothing() {
    let board = Board::new("strict").await;
    let mut whole_repo = lesson("l1", "check it");
    whole_repo.test = None;
    board.propose(&whole_repo).await;
    let line = board.line("l1").await;
    let whole: Value = serde_json::from_str(&line).unwrap();
    for changed in [
        {
            let mut with_state = whole.clone();
            with_state["state"] = json!("active");
            with_state
        },
        {
            let mut with_extra = whole.clone();
            with_extra["extra"] = json!(true);
            with_extra
        },
        {
            let mut no_test = whole.clone();
            no_test.as_object_mut().unwrap().remove("test");
            no_test
        },
    ] {
        board.approve(changed.to_string());
        assert_eq!(board.shown("web").await, [""; 0], "{changed}");
        assert_eq!(board.times_shown("l1").await, 0, "{changed}");
    }
    board.approve(&line);
    assert_eq!(board.shown("web").await, ["l1"]);
}

/// An editor can be half way through writing the file.
#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_line_approves_nothing_and_leaves_the_others() {
    let board = Board::new("damaged").await;
    for id in ["l1", "l2"] {
        board.propose(&lesson(id, "check it")).await;
    }
    let (one, two) = (board.line("l1").await, board.line("l2").await);
    let (one, two) = (one.trim_end(), two.trim_end());
    for end in 0..one.len() {
        board.approve(&one[..end]);
        assert_eq!(board.shown("web").await, [""; 0], "{}", &one[..end]);
    }
    let twice = one.replacen('{', r#"{"text":"check it","#, 1);
    for damaged in [
        format!("{one}{two}\n").into_bytes(),
        format!("{one},\n").into_bytes(),
        format!("# {one}\n").into_bytes(),
        format!("{twice}\n").into_bytes(),
        [one.as_bytes(), b"\xff\n"].concat(),
        one.encode_utf16().flat_map(u16::to_le_bytes).collect(),
    ] {
        board.approve(&damaged);
        assert_eq!(board.shown("web").await, [""; 0], "{damaged:?}");
        board.approve([damaged.as_slice(), b"\n", two.as_bytes()].concat());
        let after = board.shown("web").await;
        assert_eq!(after, ["l2"], "{damaged:?}");
    }
    board.approve(format!("\r\n\n  {one}\r\n\t{two}"));
    assert_eq!(board.shown("web").await, ["l1", "l2"], "spaces and CRLF");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_cannot_be_used_approves_nothing_and_says_so_without_its_name() {
    let board = Board::new("unusable").await;
    board.propose(&lesson("l1", "check it")).await;
    let line = board.line("l1").await;
    let refused = async |why: &str| {
        let reply = board.ask(json!({"op":"show_lessons","repo":"web"})).await;
        let error = reply["error"].as_str();
        let error = error.unwrap_or_else(|| panic!("{why}: {reply}"));
        assert!(!error.contains("hm_lessons_"), "{why}: {error}");
        assert_eq!(board.times_shown("l1").await, 0, "{why}");
    };
    let file = board.file();
    refused("no file").await;
    std::fs::create_dir(&file).unwrap();
    refused("a directory").await;
    std::fs::remove_dir(&file).unwrap();

    let most = usize::try_from(MAX_BYTES).unwrap();
    let full = |size: usize| format!("{line}{}", " ".repeat(size - line.len()));
    board.approve(full(most + 1));
    refused("one byte too long").await;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |mode| std::fs::set_permissions(&file, PermissionsExt::from_mode(mode)).unwrap();
        board.approve(&line);
        mode(0o666);
        refused("anyone can write it").await;
        std::fs::remove_file(&file).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&file).status();
        assert!(made.unwrap().success());
        refused("a pipe that nobody writes").await;
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&file, &file).unwrap();
        refused("a link to itself").await;
        std::fs::remove_file(&file).unwrap();
        let behind = board.dir.join("behind");
        std::fs::write(&behind, &line).unwrap();
        std::os::unix::fs::symlink(&behind, &file).unwrap();
        assert_eq!(board.shown("web").await, ["l1"], "a link to a good file");
        std::fs::remove_file(&file).unwrap();
    }
    board.approve(full(most));
    assert_eq!(board.shown("web").await, ["l1"], "as long as it may be");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_request_approves_a_lesson() {
    let board = Board::new("requests").await;
    let mut parked = lesson("parked", "check it");
    parked.state = "parked".into();
    board.propose(&parked).await;
    board.propose(&lesson("l1", "check it")).await;
    board.approve("");
    let line: Value = serde_json::from_str(&board.line("l1").await).unwrap();
    let path = board.file();
    for request in [
        json!({"op":"approve_lesson","id":"l1"}),
        json!({"op":"show_lessons","repo":"web","state":"new"}),
        json!({"op":"show_lessons","repo":"web","approved":[line]}),
        json!({"op":"show_lessons","repo":"web","file":path}),
    ] {
        let reply = board.ask(request.clone()).await;
        assert!(reply["error"].is_string(), "{request}: {reply}");
    }
    assert_eq!(board.shown("web").await, [""; 0]);
    board.approve(board.line("parked").await);
    assert_eq!(board.shown("web").await, [""; 0], "parked is out of use");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_active_lesson_is_shown_and_a_parked_one_is_not() {
    let board = Board::new("active").await;
    let mut active = lesson("active", "check it");
    active.state = "active".into();
    board.propose(&active).await;
    let mut parked = lesson("parked", "check it");
    parked.state = "parked".into();
    board.propose(&parked).await;
    let lines = format!(
        "{}{}",
        board.line("active").await,
        board.line("parked").await
    );
    board.approve(lines);
    assert_eq!(board.shown("web").await, ["active"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_three_of_the_repo_in_the_file_are_shown_once_each() {
    let board = Board::new("order").await;
    for id in ["a", "b", "c", "d", "e"] {
        board.propose(&lesson(id, "check it")).await;
    }
    let mut lines = String::new();
    for id in ["e", "e", "gone", "d", "b", "a"] {
        lines += &match id {
            "gone" => board
                .line("a")
                .await
                .replace(r#""id":"a""#, r#""id":"gone""#),
            _ => board.line(id).await,
        };
    }
    board.approve(lines);
    assert_eq!(board.shown("web").await, ["e", "d", "b"]);
    for (id, times) in [("e", 1), ("d", 1), ("b", 1), ("a", 0), ("c", 0)] {
        assert_eq!(board.times_shown(id).await, times, "{id}");
    }
}

/// Text that a terminal hides or turns round, but a session reads, must not get past the
/// person who approves it.
#[tokio::test(flavor = "multi_thread")]
async fn the_line_shows_characters_that_nobody_would_see() {
    let board = Board::new("hidden").await;
    let hidden = [
        '\u{202e}',
        '\u{200b}',
        '\u{2066}',
        '\u{e0041}',
        '\u{fe0f}',
        '\u{feff}',
        '\u{2800}',
        '\u{a0}',
        '\u{ad}',
    ];
    let text: String = "Grüße, 日本 \"x\" \\u0041\n\tok"
        .chars()
        .chain(hidden)
        .collect();
    board.propose(&lesson(" #{l1}\"\n", &text)).await;
    let line = board.line(" #{l1}\"\n").await;
    for c in hidden {
        assert!(!line.contains(c), "{c:?}: {line}");
    }
    assert!(line.contains("Grüße, 日本"), "{line}");
    assert!(line.contains(r"\u202e\u200b\u2066\udb40\udc41"), "{line}");
    board.approve(&line);
    assert_eq!(board.shown("web").await, [" #{l1}\"\n"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_file_no_lesson_is_shown() {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    let server = Server::bind("127.0.0.1:0", WriterQueue::new(Arc::new(db)))
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    let (r, mut w) = TcpStream::connect(addr).await.unwrap().into_split();
    w.write_all(b"{\"op\":\"show_lessons\",\"repo\":\"web\"}\n")
        .await
        .unwrap();
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await.unwrap();
    assert_eq!(line, "{\"lessons\":[]}\n");
}

/// A line has exactly the six fields that its writer chose. An extra field approves nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_with_an_extra_field_approves_nothing() {
    let board = Board::new("strict_extra").await;
    let mut plain = lesson("l1", "check it");
    plain.test = None;
    board.propose(&plain).await;
    let line = board.line("l1").await;
    let mut extra: Value = serde_json::from_str(&line).unwrap();
    extra["state"] = json!("active");
    board.approve(extra.to_string());
    assert_eq!(board.shown("web").await, [""; 0], "{extra}");
    assert_eq!(board.times_shown("l1").await, 0);

    board.approve(&line);
    assert_eq!(board.shown("web").await, ["l1"]);
}

/// A missing `test` approves nothing even when the lesson names no test.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_without_test_approves_nothing() {
    let board = Board::new("strict_test").await;
    let mut plain = lesson("l1", "check it");
    plain.test = None;
    board.propose(&plain).await;
    let line = board.line("l1").await;
    let mut lacks: Value = serde_json::from_str(&line).unwrap();
    lacks.as_object_mut().unwrap().remove("test");
    board.approve(lacks.to_string());
    assert_eq!(board.shown("web").await, [""; 0], "{lacks}");
    assert_eq!(board.times_shown("l1").await, 0);

    board.approve(&line);
    assert_eq!(board.shown("web").await, ["l1"]);
}

/// Whoever reads an array is not told which text is which.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_that_is_a_json_array_approves_nothing() {
    let board = Board::new("array").await;
    for id in ["l1", "l2"] {
        board.propose(&lesson(id, "check it")).await;
    }
    let whole: Value = serde_json::from_str(&board.line("l1").await).unwrap();
    let fields = ["id", "failure", "repo", "paths", "text", "test"];
    let array = Value::from(fields.map(|field| whole[field].clone()).to_vec());
    let two = board.line("l2").await;
    for before in ["", "  ", "\t"] {
        board.approve(format!("{before}{array}\n{two}"));
        assert_eq!(board.shown("web").await, ["l2"], "{before:?}{array}");
    }
    assert_eq!(board.times_shown("l1").await, 0);
}

/// A file that everyone may write, put in place between the check and the reading, must not
/// pass as the one that was checked. A wrong order is found only if the two threads meet, but
/// the right one passes however they run.
#[cfg(unix)]
#[test]
fn the_file_that_is_read_is_the_one_that_was_checked() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = std::env::temp_dir().join(format!("hm_lessons_swap_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let line = |id: &str| {
        json!({"id":id,"failure":"f1","repo":"web","paths":[],"text":"x","test":null}).to_string()
    };
    for (name, mode) in [("good", 0o644), ("open", 0o666)] {
        std::fs::write(dir.join(name), line(name)).unwrap();
        std::fs::set_permissions(dir.join(name), PermissionsExt::from_mode(mode)).unwrap();
    }
    let file = dir.join("approved");
    symlink("good", &file).unwrap();
    let done = AtomicBool::new(false);
    let wrong = std::thread::scope(|threads| {
        threads.spawn(|| {
            for name in ["open", "good"].into_iter().cycle() {
                if done.load(Ordering::Relaxed) {
                    break;
                }
                symlink(name, dir.join("next")).unwrap();
                std::fs::rename(dir.join("next"), &file).unwrap();
            }
        });
        let good: Value = serde_json::from_str(&line("good")).unwrap();
        let wrong = (0..20_000)
            .filter_map(|_| harbormaster::lessons::read(&file).ok())
            .flatten()
            .map(|approval| approval.line())
            .find(|line| serde_json::from_str::<Value>(line).unwrap() != good);
        done.store(true, Ordering::Relaxed);
        wrong
    });
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(wrong, None);
}

/// A device can be read like an empty file, which would hide that the path is wrong.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_device_is_not_a_file_of_lessons() {
    let board = Board::new("device").await;
    std::os::unix::fs::symlink("/dev/null", board.file()).unwrap();
    let reply = board.ask(json!({"op":"show_lessons","repo":"web"})).await;
    assert!(reply["error"].is_string(), "{reply}");
}

/// A line for an old version of a lesson does not get in the way of the right one.
#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_line_for_a_lesson_leaves_its_right_line_alone() {
    let board = Board::new("wrong_and_right").await;
    for id in ["l1", "l2"] {
        board.propose(&lesson(id, "check it")).await;
    }
    let (one, two) = (board.line("l1").await, board.line("l2").await);
    let [wrong_one, wrong_two] = [&one, &two].map(|line| line.replace("check it", "other"));
    assert_ne!(wrong_one, one);
    board.approve(format!("{wrong_one}{one}{two}{wrong_two}"));
    assert_eq!(board.shown("web").await, ["l1", "l2"]);
    for id in ["l1", "l2"] {
        assert_eq!(board.times_shown(id).await, 1, "{id}");
    }
}

/// The safe way to change the file while the server runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_moved_into_place_counts_at_once() {
    let board = Board::new("moved").await;
    for id in ["l1", "l2"] {
        board.propose(&lesson(id, "check it")).await;
    }
    board.approve(board.line("l1").await);
    assert_eq!(board.shown("web").await, ["l1"]);
    let next = board.dir.join("next");
    std::fs::write(&next, board.line("l2").await).unwrap();
    std::fs::rename(&next, board.file()).unwrap();
    assert_eq!(board.shown("web").await, ["l2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_line_shows_hidden_characters_in_every_field_that_may_have_them() {
    let board = Board::new("hidden_fields").await;
    let hidden = "\u{202e}\u{303f}\u{13441}\u{13442}\u{1d159}\u{1da7f}\u{1da80}\u{301}";
    let failure = format!("f{hidden}");
    let record = Failure::new(&failure, "t1", 1, "failed", "pc/a", 2, "broke");
    board.db.insert_failure(&record).await.unwrap();
    let mut proposed = lesson(&format!("l{hidden}"), &format!("text{hidden}"));
    proposed.failure = failure;
    proposed.paths = vec![format!("src/{hidden}")];
    proposed.test = Some(format!("test{hidden}"));
    board.propose(&proposed).await;

    let line = board.line(&proposed.id).await;
    assert!(line.is_ascii(), "{line}");
    let sent = json!({"id":proposed.id,"failure":proposed.failure,"repo":"web",
        "paths":proposed.paths,"text":proposed.text,"test":proposed.test});
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), sent);
    board.approve(&line);
    assert_eq!(board.shown("web").await, [proposed.id]);
}
