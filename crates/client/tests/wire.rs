//! The client against a hand-written server that shares no code with harbormaster.
//! It checks every request line and answers with fixed lines. Exchanges given to
//! `documented` must appear in docs/USAGE.md. The rest are written by hand and
//! not compared with that file, among them every `get_note`, `list_notes`,
//! `search_notes`, `search_notes_pattern`, `list_recent_notes`, `get_task` and
//! `list_tasks`, whose replies USAGE.md abbreviates with `...`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::pin::pin;
use std::task::{Context, Waker};
use std::thread::JoinHandle;
use std::time::Duration;

use harbormaster_client::{
    Client, Error, Failure, FailureEvent, FailureFile, FailureFilter, Lesson, LessonFilter,
    NewTask, NextFilter, Note, NoteFilter, Task,
};
use serde_json::Value;

const USAGE: &str = include_str!("../../../docs/USAGE.md");

type Exchange = (&'static str, &'static str);

/// An exchange that USAGE.md shows in full, on one line.
fn documented(request: &'static str, reply: &'static str) -> Exchange {
    let shown = USAGE
        .lines()
        .find_map(|l| l.strip_prefix(request))
        .and_then(|rest| rest.trim_start().strip_prefix("->"))
        .unwrap_or_else(|| panic!("USAGE.md does not show {request}"));
    assert!(shown.trim_start().starts_with(reply), "USAGE.md: {shown}");
    (request, reply)
}

/// Accepts one connection and hands it to `serve` on its own thread.
fn listen(serve: impl FnOnce(TcpStream) + Send + 'static) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        serve(stream);
    });
    (addr, server)
}

/// One connection that must carry exactly `script`, in order, and nothing more.
/// Requests are compared as JSON values, because key order has no meaning.
async fn scripted(script: Vec<Exchange>) -> (Client, JoinHandle<()>) {
    let (addr, server) = listen(move |mut stream| {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        for (request, reply) in script {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let line = line.strip_suffix('\n').expect("a request ends in \\n");
            assert!(line.starts_with('{') && line.ends_with('}'), "{line:?}");
            let got: Value = serde_json::from_str(line).unwrap();
            let want: Value = serde_json::from_str(request).unwrap();
            assert_eq!(got, want);
            stream.write_all(format!("{reply}\n").as_bytes()).unwrap();
        }
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "", "the client sent more than the script");
    });
    (Client::connect(addr).await.unwrap(), server)
}

fn finish(client: Client, server: JoinHandle<()>) {
    drop(client);
    server.join().unwrap();
}

/// Answers the first request with `bytes` as they are, then closes.
async fn raw(bytes: &'static [u8]) -> Client {
    let (addr, _) = listen(move |mut stream| {
        let mut line = String::new();
        BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        stream.write_all(bytes).unwrap();
    });
    Client::connect(addr).await.unwrap()
}

fn usage_note() -> Note {
    Note::new(
        "<uuid>",
        1_766_275_200,
        "oakprow",
        "decision",
        "use plain WAL",
    )
}

#[test]
fn a_reply_over_the_limit_is_printed_with_the_limit() {
    let said = Error::ReplyTooLarge { limit: 4096 }.to_string();
    assert!(said.contains("4096"), "{said}");
}

#[tokio::test]
async fn notes_are_sent_and_read_as_documented() {
    let (mut c, server) = scripted(vec![
        documented(
            r#"{"op":"insert_note","id":"<uuid>","ts":1766275200,"author":"oakprow","kind":"decision","body":"use plain WAL"}"#,
            r#"{"ok":true}"#,
        ),
        (
            r#"{"op":"get_note","id":"<uuid>"}"#,
            r#"{"note":{"id":"<uuid>","ts":1766275200,"author":"oakprow","kind":"decision","body":"use plain WAL"}}"#,
        ),
        (r#"{"op":"get_note","id":"n9"}"#, r#"{"note":null}"#),
        documented(r#"{"op":"count_notes"}"#, r#"{"count":1}"#),
        (
            r#"{"op":"search_notes","keyword":"plain WAL"}"#,
            r#"{"notes":[{"id":"<uuid>","ts":1766275200,"author":"oakprow","kind":"decision","body":"use plain WAL"},{"id":"n2","ts":5,"author":"b","kind":"handoff","body":"plain WAL too"}]}"#,
        ),
        (
            r#"{"op":"search_notes_pattern","pattern":"%WAL%"}"#,
            r#"{"notes":[]}"#,
        ),
    ])
    .await;
    c.insert_note(&usage_note()).await.unwrap();
    assert_eq!(c.get_note("<uuid>").await.unwrap(), Some(usage_note()));
    assert_eq!(c.get_note("n9").await.unwrap(), None);
    assert_eq!(c.count_notes().await.unwrap(), 1);
    assert_eq!(
        c.search_notes("plain WAL").await.unwrap(),
        [
            usage_note(),
            Note::new("n2", 5, "b", "handoff", "plain WAL too")
        ]
    );
    assert_eq!(c.search_notes_pattern("%WAL%").await.unwrap(), []);
    finish(c, server);
}

/// `task` and `received_at` of the note are the server's to say, so they are not sent.
#[tokio::test]
async fn a_note_is_put_on_a_task_as_documented_and_a_tasks_notes_are_read() {
    let put = r#"{"op":"insert_note_on_task","id":"n3","ts":1766275200,"author":"server/lead","kind":"decision","body":"Leave the old table alone.","task":"t1"}"#;
    let list = r#"{"op":"list_notes","task":"t1"}"#;
    let (mut c, server) = scripted(vec![
        documented(put, r#"{"ok":true}"#),
        (put, r#"{"ok":false}"#),
        (put, r#"{"error":"no t1","code":"no_such_task"}"#),
        (
            list,
            r#"{"notes":[{"id":"n3","ts":1766275200,"author":"server/lead","kind":"decision","body":"Leave the old table alone.","task":"t1","received_at":1766275201},{"id":"n4","ts":1766275300,"author":"a","kind":"k","body":"b","task":"t1","received_at":7}]}"#,
        ),
        (list, r#"{"notes":[]}"#),
        (list, r#"{"note":null}"#),
    ])
    .await;
    let mut note = Note::new(
        "n3",
        1_766_275_200,
        "server/lead",
        "decision",
        "Leave the old table alone.",
    );
    note.task = Some("other".into());
    note.received_at = Some(1);
    c.insert_note_on_task(&note, "t1").await.unwrap();
    let got = c.insert_note_on_task(&note, "t1").await;
    assert!(matches!(got, Err(Error::Protocol(_))), "{got:?}");
    let got = c.insert_note_on_task(&note, "t1").await;
    assert!(
        matches!(&got, Err(Error::Refused { code, .. }) if code == "no_such_task"),
        "{got:?}"
    );

    note.task = Some("t1".into());
    note.received_at = Some(1_766_275_201);
    let mut other = Note::new("n4", 1_766_275_300, "a", "k", "b");
    other.task = Some("t1".into());
    other.received_at = Some(7);
    assert_eq!(c.list_notes("t1").await.unwrap(), [note, other]);
    assert_eq!(c.list_notes("t1").await.unwrap(), []);
    let got = c.list_notes("t1").await;
    assert!(matches!(got, Err(Error::Protocol(_))), "{got:?}");
    finish(c, server);
}

fn filter(author: Option<&str>, kind: Option<&str>, limit: Option<i64>) -> NoteFilter {
    let mut filter = NoteFilter::default();
    filter.author = author.map(Into::into);
    filter.kind = kind.map(Into::into);
    filter.limit = limit;
    filter
}

#[tokio::test]
async fn recent_notes_are_sent_and_read_as_documented() {
    let all = r#"{"op":"list_recent_notes"}"#;
    let by_author = r#"{"op":"list_recent_notes","author":"ann"}"#;
    let by_kind = r#"{"op":"list_recent_notes","kind":"decision"}"#;
    let filtered = r#"{"op":"list_recent_notes","author":"ann","kind":"decision","limit":5}"#;
    const REPLY: &str = r#"{"notes":[{"id":"n2","ts":20,"author":"ann","kind":"decision","task":"t1","received_at":21,"body_start":"newer","body_bytes":5},{"id":"n1","ts":10,"author":"ann","kind":"decision","task":null,"received_at":null,"body_start":"old","body_bytes":900}]}"#;
    let (mut c, server) = scripted(vec![
        (all, REPLY),
        (by_author, REPLY),
        (by_kind, REPLY),
        (filtered, REPLY),
        (filtered, r#"{"note":null}"#),
        (
            filtered,
            r#"{"error":"bad request: unknown variant `list_recent_notes`, expected one of `insert_note`, `insert_task` at line 1 column 30"}"#,
        ),
    ])
    .await;
    let got = c
        .list_recent_notes(&filter(None, None, None))
        .await
        .unwrap();
    let read: Vec<_> = got
        .iter()
        .map(|n| (n.id.as_str(), n.ts, n.author.as_str(), n.kind.as_str()))
        .collect();
    assert_eq!(
        read,
        [("n2", 20, "ann", "decision"), ("n1", 10, "ann", "decision")]
    );
    let rest: Vec<_> = got
        .iter()
        .map(|n| {
            (
                n.task.as_deref(),
                n.received_at,
                n.body_start.as_str(),
                n.body_bytes,
            )
        })
        .collect();
    assert_eq!(
        rest,
        [(Some("t1"), Some(21), "newer", 5), (None, None, "old", 900)]
    );
    let wanted = got;
    assert_eq!(
        c.list_recent_notes(&filter(Some("ann"), None, None))
            .await
            .unwrap(),
        wanted
    );
    assert_eq!(
        c.list_recent_notes(&filter(None, Some("decision"), None))
            .await
            .unwrap(),
        wanted
    );
    assert_eq!(
        c.list_recent_notes(&filter(Some("ann"), Some("decision"), Some(5)))
            .await
            .unwrap(),
        wanted
    );
    let got = c
        .list_recent_notes(&filter(Some("ann"), Some("decision"), Some(5)))
        .await;
    assert!(matches!(got, Err(Error::Protocol(_))), "{got:?}");
    let old = c
        .list_recent_notes(&filter(Some("ann"), Some("decision"), Some(5)))
        .await;
    assert!(
        matches!(&old, Err(Error::Server(m)) if m.contains("unknown variant `list_recent_notes`")),
        "{old:?}"
    );
    assert!(c.is_usable());
    finish(c, server);
}

/// The client must not fall back to `insert_note`: the note would have no task.
#[tokio::test]
async fn a_server_without_the_requests_for_a_tasks_notes_is_an_error_and_nothing_else_is_sent() {
    let (mut c, server) = scripted(vec![
        (
            r#"{"op":"insert_note_on_task","id":"n1","ts":5,"author":"a","kind":"k","body":"b","task":"t1"}"#,
            r#"{"error":"bad request: unknown variant `insert_note_on_task`, expected one of `insert_note`, `insert_task` at line 1 column 27"}"#,
        ),
        (
            r#"{"op":"list_notes","task":"t1"}"#,
            r#"{"error":"bad request: unknown variant `list_notes`, expected one of `insert_note`, `insert_task` at line 1 column 18"}"#,
        ),
    ])
    .await;
    let note = Note::new("n1", 5, "a", "k", "b");
    let put = c.insert_note_on_task(&note, "t1").await.unwrap_err();
    let list = c.list_notes("t1").await.unwrap_err();
    for err in [put, list] {
        assert!(
            matches!(&err, Error::Server(m) if m.contains("unknown variant")),
            "{err:?}"
        );
    }
    assert!(c.is_usable());
    finish(c, server);
}

#[tokio::test]
async fn text_that_needs_escaping_stays_on_one_line() {
    let (mut c, server) = scripted(vec![
        (
            r#"{"op":"insert_note","id":"n1","ts":-1,"author":"a","kind":"k","body":"one\ntwo\r \"q\" \\ \u00e9 \u0000"}"#,
            r#"{"ok":true}"#,
        ),
        (
            r#"{"op":"get_note","id":"n1"}"#,
            r#"{"note":{"id":"n1","ts":-1,"author":"a","kind":"k","body":"one\ntwo\r \"q\" \\ \u00e9 \u0000"}}"#,
        ),
    ])
    .await;
    let note = Note::new("n1", -1, "a", "k", "one\ntwo\r \"q\" \\ \u{e9} \0");
    c.insert_note(&note).await.unwrap();
    assert_eq!(c.get_note("n1").await.unwrap(), Some(note));
    finish(c, server);
}

fn assert_task(
    t: &Task,
    id: &str,
    state: &str,
    owner: Option<&str>,
    version: i64,
    lease: Option<i64>,
) {
    assert_eq!(t.id, id);
    assert_eq!(t.title, "fix CI");
    assert_eq!(t.state, state);
    assert_eq!(t.owner.as_deref(), owner);
    assert_eq!(t.version, version);
    assert_eq!(t.lease_until, lease);
}

#[tokio::test]
async fn tasks_are_sent_and_read_as_documented() {
    let (mut c, server) = scripted(vec![
        documented(
            r#"{"op":"insert_task","id":"t1","title":"fix CI"}"#,
            r#"{"ok":true}"#,
        ),
        (
            r#"{"op":"get_task","id":"t1"}"#,
            r#"{"task":{"state":"open","owner":null,"version":0,"id":"t1","title":"fix CI","lease_until":null}}"#,
        ),
        (r#"{"op":"get_task","id":"t9"}"#, r#"{"task":null}"#),
        (
            r#"{"op":"list_tasks","state":"open"}"#,
            r#"{"tasks":[{"id":"t1","title":"fix CI","state":"open","owner":null,"version":0,"lease_until":null}]}"#,
        ),
        (
            r#"{"op":"list_tasks"}"#,
            r#"{"tasks":[{"id":"t1","title":"fix CI","state":"open","owner":null,"version":0,"lease_until":null},{"id":"t2","title":"fix CI","state":"claimed","owner":"oakprow","version":3,"lease_until":1766275500}]}"#,
        ),
    ])
    .await;
    c.insert_task("t1", "fix CI").await.unwrap();
    let t = c.get_task("t1").await.unwrap().unwrap();
    assert_task(&t, "t1", "open", None, 0, None);
    assert_eq!(c.get_task("t9").await.unwrap(), None);
    assert_eq!(c.list_tasks(Some("open")).await.unwrap(), [t]);
    let all = c.list_tasks(None).await.unwrap();
    assert_eq!(all.len(), 2);
    assert_task(&all[0], "t1", "open", None, 0, None);
    assert_task(
        &all[1],
        "t2",
        "claimed",
        Some("oakprow"),
        3,
        Some(1_766_275_500),
    );
    finish(c, server);
}

/// An optional field is sent only when it is set. A server refuses a field it does not
/// know, so one that is always sent would shut a newer client out of an older server.
#[tokio::test]
async fn a_task_is_created_as_documented_and_sends_only_the_fields_that_are_set() {
    let bare = r#"{"op":"create_task","id":"t1","title":"fix CI","created_by":"lead"}"#;
    let (mut c, server) = scripted(vec![
        documented(
            r#"{"op":"create_task","id":"t2","title":"fix the login test","created_by":"server/lead","brief":"Run it 50 times and find why it fails.","repo":"web","assignee":"pc"}"#,
            r#"{"created":true}"#,
        ),
        (bare, r#"{"created":false}"#),
        (bare, r#"{"created":true,"a_field_from_later":true}"#),
        (bare, r#"{"ok":true}"#),
        (bare, r#"{"created":"yes"}"#),
        (
            bare,
            r#"{"error":"a different `brief`","code":"already_exists"}"#,
        ),
        documented(
            r#"{"op":"create_task","id":"t3","title":"release it","created_by":"server/lead","blocked_by":["t1","t2"]}"#,
            r#"{"created":true}"#,
        ),
    ])
    .await;
    let mut full = NewTask::new("t2", "fix the login test", "server/lead");
    full.brief = Some("Run it 50 times and find why it fails.".into());
    full.repo = Some("web".into());
    full.assignee = Some("pc".into());
    assert!(c.create_task(&full).await.unwrap().created);

    let task = NewTask::new("t1", "fix CI", "lead");
    for want in [false, true] {
        assert_eq!(c.create_task(&task).await.unwrap().created, want);
    }
    for _ in 0..2 {
        let got = c.create_task(&task).await;
        assert!(matches!(got, Err(Error::Protocol(_))), "{got:?}");
    }
    let err = c.create_task(&task).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "already_exists"),
        "{err:?}"
    );

    let mut waits = NewTask::new("t3", "release it", "server/lead");
    waits.blocked_by = vec!["t1".into(), "t2".into()];
    assert!(c.create_task(&waits).await.unwrap().created);
    finish(c, server);
}

/// The task is made by then, so nothing in the place of the hint is an error. A server up to
/// `0.2.0-alpha.2` sends none.
#[tokio::test]
async fn a_created_task_brings_the_hint_that_the_server_sends_with_it() {
    let request = r#"{"op":"create_task","id":"t1","title":"x","created_by":"lead","repo":"Web"}"#;
    let hint = "is Web spelled right? The repos that have either: web";
    let (mut c, server) = scripted(vec![
        (
            request,
            r#"{"created":true,"hint":"is Web spelled right? The repos that have either: web"}"#,
        ),
        (request, r#"{"created":true}"#),
        (request, r#"{"created":false}"#),
        (request, r#"{"created":true,"hint":null}"#),
        (request, r#"{"created":true,"hint":["web"]}"#),
    ])
    .await;
    let mut task = NewTask::new("t1", "x", "lead");
    task.repo = Some("Web".into());
    for want in [
        (true, Some(hint)),
        (true, None),
        (false, None),
        (true, None),
        (true, None),
    ] {
        let made = c.create_task(&task).await.unwrap();
        assert_eq!((made.created, made.hint.as_deref()), want);
    }
    finish(c, server);
}

/// The client must not fall back to `insert_task`: that would drop the brief.
#[tokio::test]
async fn a_server_without_create_task_is_an_error_and_nothing_else_is_sent() {
    let (mut c, server) = scripted(vec![(
        r#"{"op":"create_task","id":"t1","title":"x","created_by":"lead","brief":"b"}"#,
        r#"{"error":"bad request: unknown variant `create_task`, expected one of `insert_note`, `insert_task` at line 1 column 19"}"#,
    )])
    .await;
    let mut task = NewTask::new("t1", "x", "lead");
    task.brief = Some("b".into());
    let err = c.create_task(&task).await.unwrap_err();
    assert!(
        matches!(&err, Error::Server(m) if m.contains("unknown variant `create_task`")),
        "{err:?}"
    );
    assert!(c.is_usable());
    finish(c, server);
}

/// The replies are those of `0.2.0-alpha.2`. The client must not send the task again without
/// its blockers: it would look ready.
#[tokio::test]
async fn a_server_that_knows_no_blockers_is_an_error_and_nothing_else_is_sent() {
    let (mut c, server) = scripted(vec![
        (
            r#"{"op":"create_task","id":"t3","title":"x","created_by":"lead","blocked_by":["t1"]}"#,
            r#"{"error":"bad request: unknown field `blocked_by`, expected one of `id`, `title`, `created_by`, `brief`, `repo`, `assignee`"}"#,
        ),
        (
            r#"{"op":"remove_blocker","id":"t3","blocker":"t1"}"#,
            r#"{"error":"bad request: unknown variant `remove_blocker`, expected one of `insert_note`, `insert_task` at line 1 column 22"}"#,
        ),
    ])
    .await;
    let mut task = NewTask::new("t3", "x", "lead");
    task.blocked_by = vec!["t1".into()];
    let create = c.create_task(&task).await.unwrap_err();
    let remove = c.remove_blocker("t3", "t1").await.unwrap_err();
    for (err, says) in [
        (create, "unknown field `blocked_by`"),
        (remove, "unknown variant `remove_blocker`"),
    ] {
        assert!(
            matches!(&err, Error::Server(m) if m.contains(says)),
            "{err:?}"
        );
    }
    assert!(c.is_usable());
    finish(c, server);
}

#[tokio::test]
async fn a_link_is_taken_away_as_documented() {
    let remove = r#"{"op":"remove_blocker","id":"t3","blocker":"t2"}"#;
    let (mut c, server) = scripted(vec![
        documented(remove, r#"{"removed":true}"#),
        (remove, r#"{"removed":false}"#),
        (remove, r#"{"ok":true}"#),
    ])
    .await;
    assert!(c.remove_blocker("t3", "t2").await.unwrap());
    assert!(!c.remove_blocker("t3", "t2").await.unwrap());
    let got = c.remove_blocker("t3", "t2").await;
    assert!(matches!(got, Err(Error::Protocol(_))), "{got:?}");
    finish(c, server);
}

/// `assignee` is always sent: the server refuses a request without it.
#[tokio::test]
async fn a_task_is_assigned_as_documented_and_no_name_is_sent_as_null() {
    let to_box = r#"{"op":"assign_task","id":"t1","assignee":"box","expected_version":0}"#;
    let to_anyone = r#"{"op":"assign_task","id":"t1","assignee":null,"expected_version":1}"#;
    let (mut c, server) = scripted(vec![
        documented(to_box, r#"{"assigned":true}"#),
        (to_anyone, r#"{"assigned":false}"#),
        (to_anyone, r#"{"ok":true}"#),
        (
            to_anyone,
            r#"{"error":"bad request: unknown variant `assign_task`, expected one of `insert_note`, `insert_task` at line 1 column 19"}"#,
        ),
    ])
    .await;
    assert!(c.assign_task("t1", Some("box"), 0).await.unwrap());
    assert!(!c.assign_task("t1", None, 1).await.unwrap());
    let got = c.assign_task("t1", None, 1).await;
    assert!(matches!(got, Err(Error::Protocol(_))), "{got:?}");
    let too_old = c.assign_task("t1", None, 1).await;
    assert!(
        matches!(&too_old, Err(Error::Server(m)) if m.contains("unknown variant `assign_task`")),
        "{too_old:?}"
    );
    assert!(c.is_usable());
    finish(c, server);
}

#[tokio::test]
async fn a_task_is_cancelled_and_reopened_as_documented() {
    let cancel = r#"{"op":"cancel_task","id":"t1","expected_version":0}"#;
    let reopen = r#"{"op":"reopen_task","id":"t1","expected_version":1}"#;
    let (mut c, server) = scripted(vec![
        documented(cancel, r#"{"cancelled":true}"#),
        documented(reopen, r#"{"reopened":true}"#),
        (cancel, r#"{"cancelled":false}"#),
        (reopen, r#"{"reopened":false}"#),
        (cancel, r#"{"ok":true}"#),
        (
            cancel,
            r#"{"error":"bad request: unknown variant `cancel_task`, expected one of `insert_note`, `insert_task` at line 1 column 19"}"#,
        ),
    ])
    .await;
    assert!(c.cancel_task("t1", 0).await.unwrap());
    assert!(c.reopen_task("t1", 1).await.unwrap());
    assert!(!c.cancel_task("t1", 0).await.unwrap());
    assert!(!c.reopen_task("t1", 1).await.unwrap());
    let got = c.cancel_task("t1", 0).await;
    assert!(matches!(got, Err(Error::Protocol(_))), "{got:?}");
    let too_old = c.cancel_task("t1", 0).await;
    assert!(
        matches!(&too_old, Err(Error::Server(m)) if m.contains("unknown variant `cancel_task`")),
        "{too_old:?}"
    );
    assert!(c.is_usable());
    finish(c, server);
}

/// The other tests here answer as a server from before these fields.
#[tokio::test]
async fn the_newer_fields_are_read_and_are_none_when_a_server_leaves_them_out() {
    let get_note = r#"{"op":"get_note","id":"n1"}"#;
    let get_task = r#"{"op":"get_task","id":"t1"}"#;
    let (mut c, server) = scripted(vec![
        (
            get_note,
            r#"{"note":{"id":"n1","ts":5,"author":"a","kind":"k","body":"b","task":"t1","received_at":1766275201}}"#,
        ),
        (
            get_note,
            r#"{"note":{"id":"n1","ts":5,"author":"a","kind":"k","body":"b"}}"#,
        ),
        (
            get_task,
            r#"{"task":{"id":"t1","title":"x","state":"open","owner":null,"version":0,"lease_until":null,"repo":"org/app","assignee":"pc","created_by":"lead","created_at":1766275200,"updated_at":1766275300,"blocked_by":[{"id":"t0","state":"failed","a_field_from_later":1},{"id":"t2","state":"missing"}],"brief":"do this"}}"#,
        ),
        (
            get_task,
            r#"{"task":{"id":"t1","title":"x","state":"open","owner":null,"version":0,"lease_until":null}}"#,
        ),
        (
            get_task,
            r#"{"task":{"id":"t1","title":"x","state":"open","owner":null,"version":0,"lease_until":null,"repo":"org/app","assignee":"pc","created_by":"lead","created_at":1766275200,"updated_at":1766275300,"brief":"do this"}}"#,
        ),
    ])
    .await;

    let n = c.get_note("n1").await.unwrap().unwrap();
    assert_eq!(n.task.as_deref(), Some("t1"));
    assert_eq!(n.received_at, Some(1_766_275_201));
    let n = c.get_note("n1").await.unwrap().unwrap();
    assert_eq!((n.task, n.received_at), (None, None));

    let t = c.get_task("t1").await.unwrap().unwrap();
    assert_eq!(t.repo.as_deref(), Some("org/app"));
    assert_eq!(t.assignee.as_deref(), Some("pc"));
    assert_eq!(t.created_by.as_deref(), Some("lead"));
    assert_eq!(t.created_at, Some(1_766_275_200));
    assert_eq!(t.updated_at, Some(1_766_275_300));
    assert_eq!(t.brief.as_deref(), Some("do this"));
    let blockers = t.blocked_by.iter();
    let blockers: Vec<_> = blockers.map(|b| (&*b.id, &*b.state)).collect();
    assert_eq!(blockers, [("t0", "failed"), ("t2", "missing")]);
    let t = c.get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.repo, t.assignee, t.created_by), (None, None, None));
    assert_eq!((t.created_at, t.updated_at, t.brief), (None, None, None));
    assert_eq!(t.blocked_by, []);
    let t = c.get_task("t1").await.unwrap().unwrap();
    assert_eq!(t.repo.as_deref(), Some("org/app"));
    assert_eq!(t.assignee.as_deref(), Some("pc"));
    assert_eq!(t.created_by.as_deref(), Some("lead"));
    assert_eq!(t.created_at, Some(1_766_275_200));
    assert_eq!(t.updated_at, Some(1_766_275_300));
    assert_eq!(t.brief.as_deref(), Some("do this"));
    assert_eq!(t.blocked_by, []);
    finish(c, server);
}

#[tokio::test]
async fn claim_next_task_is_sent_as_documented_and_both_answers_are_read() {
    let with_repo = r#"{"op":"claim_next_task","owner":"pc/alice","repo":"web","ttl":900}"#;
    let without_repo = r#"{"op":"claim_next_task","owner":"pc/alice","ttl":900}"#;
    const TASK_REPLY: &str = r#"{"task":{"id":"t1","title":"fix","state":"claimed","owner":"pc/alice","version":3,"lease_until":1766275500,"repo":"web","assignee":null,"created_by":"lead","created_at":1766275200,"updated_at":1766275300,"brief":"do the work","blocked_by":[]},"taken_over":true}"#;
    const TASK_REPLY_FALSE: &str = r#"{"task":{"id":"t2","title":"other","state":"claimed","owner":"pc/alice","version":4,"lease_until":1766275600,"repo":"web","assignee":null,"created_by":"lead","created_at":1766275200,"updated_at":1766275300,"brief":"other work","blocked_by":[]},"taken_over":false}"#;
    documented(with_repo, r#"{"task":{...},"taken_over":false}"#);
    let (mut c, server) = scripted(vec![
        (with_repo, TASK_REPLY),
        (with_repo, TASK_REPLY_FALSE),
        (with_repo, r#"{"task":null}"#),
        (without_repo, r#"{"task":null}"#),
    ])
    .await;
    let mut filter = NextFilter::default();
    filter.repo = Some("web".into());
    let got = c
        .claim_next_task("pc/alice", &filter, 900)
        .await
        .unwrap()
        .unwrap();
    assert!(got.taken_over);
    assert_eq!(got.task.id, "t1");
    assert_eq!(got.task.state, "claimed");
    assert_eq!(got.task.owner.as_deref(), Some("pc/alice"));
    assert_eq!(got.task.version, 3);
    assert_eq!(got.task.lease_until, Some(1_766_275_500));
    assert_eq!(got.task.brief.as_deref(), Some("do the work"));
    let again = c
        .claim_next_task("pc/alice", &filter, 900)
        .await
        .unwrap()
        .unwrap();
    assert!(!again.taken_over);
    assert_eq!(again.task.id, "t2");
    assert_eq!(
        c.claim_next_task("pc/alice", &filter, 900).await.unwrap(),
        None
    );
    assert_eq!(
        c.claim_next_task("pc/alice", &NextFilter::default(), 900)
            .await
            .unwrap(),
        None
    );
    finish(c, server);
}

#[tokio::test]
async fn a_broken_claim_next_task_reply_is_a_protocol_error_and_an_old_server_is_an_error() {
    let request = r#"{"op":"claim_next_task","owner":"pc/alice","ttl":900}"#;
    const NO_TAKEN_OVER: &str = r#"{"task":{"id":"t1","title":"x","state":"claimed","owner":"pc/alice","version":1,"lease_until":1766275500}}"#;
    const WRONG_TAKEN_OVER: &str = r#"{"task":{"id":"t1","title":"x","state":"claimed","owner":"pc/alice","version":1,"lease_until":1766275500},"taken_over":"false"}"#;
    const WRONG_TASK_FIELD: &str = r#"{"task":{"id":"t1","title":"x","state":"claimed","owner":"pc/alice","version":"1","lease_until":1766275500},"taken_over":false}"#;
    const SHORT_TASK: &str = r#"{"task":{"id":"t1"},"taken_over":false}"#;
    const NULL_WITH_BAD_TAKEN_OVER: &str = r#"{"task":null,"taken_over":"false"}"#;
    let (mut c, server) = scripted(vec![
        (request, r#"{}"#),
        (request, r#"{"taken_over":false}"#),
        (request, r#"{"task":5,"taken_over":false}"#),
        (request, NO_TAKEN_OVER),
        (request, WRONG_TAKEN_OVER),
        (request, WRONG_TASK_FIELD),
        (request, SHORT_TASK),
        (request, NULL_WITH_BAD_TAKEN_OVER),
        (
            request,
            r#"{"error":"bad request: unknown variant `claim_next_task`, expected one of `insert_note`, `insert_task` at line 1 column 20"}"#,
        ),
    ])
    .await;
    for case in 0..8 {
        let got = c
            .claim_next_task("pc/alice", &NextFilter::default(), 900)
            .await;
        assert!(
            matches!(got, Err(Error::Protocol(_))),
            "case {case}: {got:?}"
        );
        assert!(c.is_usable());
    }
    let too_old = c
        .claim_next_task("pc/alice", &NextFilter::default(), 900)
        .await;
    assert!(
        matches!(&too_old, Err(Error::Server(m)) if m.contains("unknown variant `claim_next_task`")),
        "{too_old:?}"
    );
    assert!(c.is_usable());
    finish(c, server);
}

#[tokio::test]
async fn claims_and_leases_are_sent_and_read_as_documented() {
    let leased =
        r#"{"op":"claim_task_leased","id":"t1","owner":"oakprow","expected_version":0,"ttl":300}"#;
    let renew = r#"{"op":"renew_lease","id":"t1","owner":"oakprow","version":1,"ttl":300}"#;
    let reclaim = r#"{"op":"reclaim_expired","id":"t1","owner":"other","version":1,"ttl":300}"#;
    let (mut c, server) = scripted(vec![
        documented(leased, r#"{"claimed":true,"lease_until":1766275500}"#),
        (leased, r#"{"claimed":false}"#),
        documented(renew, r#"{"extended":true,"lease_until":1766275500}"#),
        (renew, r#"{"extended":false}"#),
        documented(reclaim, r#"{"reclaimed":true,"lease_until":1766275800}"#),
        (reclaim, r#"{"reclaimed":false}"#),
    ])
    .await;
    for want in [true, false] {
        let got = c.claim_task_leased("t1", "oakprow", 0, 300).await.unwrap();
        assert_eq!(got, want);
    }
    for want in [true, false] {
        assert_eq!(c.renew_lease("t1", "oakprow", 1, 300).await.unwrap(), want);
    }
    for want in [true, false] {
        assert_eq!(
            c.reclaim_expired("t1", "other", 1, 300).await.unwrap(),
            want
        );
    }
    finish(c, server);
}

#[tokio::test]
async fn a_lease_until_that_is_not_a_time_is_a_protocol_error() {
    let leased =
        r#"{"op":"claim_task_leased","id":"t1","owner":"a","expected_version":0,"ttl":60}"#;
    let (mut c, server) = scripted(vec![
        (leased, r#"{"claimed":true,"lease_until":"1766275500"}"#),
        (
            leased,
            r#"{"claimed":true,"lease_until":18446744073709551615}"#,
        ),
        (leased, r#"{"claimed":true,"lease_until":-1}"#),
        (leased, r#"{"claimed":true,"lease_until":1766275500}"#),
        (leased, r#"{"claimed":false,"lease_until":1766275500}"#),
        (leased, r#"{"claimed":true,"lease_until":0}"#),
    ])
    .await;
    for case in 0..3 {
        let got = c.claim_task_leased_until("t1", "a", 0, 60).await;
        assert!(
            matches!(&got, Err(Error::Protocol(said)) if said.starts_with("`lease_until`: ")),
            "case {case}: {got:?}"
        );
        assert!(c.is_usable());
    }
    let granted = c.claim_task_leased_until("t1", "a", 0, 60).await.unwrap();
    assert_eq!(
        (granted.granted, granted.lease_until),
        (true, Some(1_766_275_500))
    );
    let refused = c.claim_task_leased_until("t1", "a", 0, 60).await.unwrap();
    assert_eq!((refused.granted, refused.lease_until), (false, None));
    let zero = c.claim_task_leased_until("t1", "a", 0, 60).await.unwrap();
    assert_eq!((zero.granted, zero.lease_until), (true, Some(0)));
    finish(c, server);
}

#[tokio::test]
async fn a_refused_lease_reply_is_checked_like_any_other() {
    let leased =
        r#"{"op":"claim_task_leased","id":"t1","owner":"a","expected_version":0,"ttl":60}"#;
    let (mut c, server) = scripted(vec![
        (leased, r#"{"claimed":false,"lease_until":-1}"#),
        (leased, r#"{"claimed":false,"lease_until":"1766275500"}"#),
    ])
    .await;
    for case in 0..2 {
        let got = c.claim_task_leased_until("t1", "a", 0, 60).await;
        assert!(
            matches!(&got, Err(Error::Protocol(said)) if said.starts_with("`lease_until`: ")),
            "case {case}: {got:?}"
        );
        assert!(c.is_usable());
    }
    finish(c, server);
}

/// USAGE.md tells readers to know a failed socket by this start.
#[test]
fn an_error_of_the_socket_starts_with_io() {
    let said = Error::Io(std::io::Error::other("boom")).to_string();
    assert!(said.starts_with("io: "), "{said}");
}

#[tokio::test]
async fn a_lesson_filter_sends_all_of_its_paths() {
    let list = r#"{"op":"list_lessons","repo":"web","paths":["src/a.rs","src/b.rs"]}"#;
    let (mut c, server) = scripted(vec![(list, r#"{"lessons":[]}"#)]).await;
    let mut filter = LessonFilter::new("web");
    filter.paths = vec!["src/a.rs".into(), "src/b.rs".into()];
    assert_eq!(c.list_lessons(&filter).await.unwrap(), []);
    finish(c, server);
}

#[tokio::test]
async fn a_lease_reply_without_its_grant_is_a_protocol_error() {
    let leased =
        r#"{"op":"claim_task_leased","id":"t1","owner":"a","expected_version":0,"ttl":60}"#;
    let (mut c, server) = scripted(vec![(leased, r#"{"lease_until":null}"#)]).await;
    let got = c.claim_task_leased_until("t1", "a", 0, 60).await;
    assert!(
        matches!(&got, Err(Error::Protocol(said)) if said.contains("claimed")),
        "{got:?}"
    );
    assert!(c.is_usable());
    finish(c, server);
}

/// The test above is a program that does not call `show_briefs`: it sends no new field.
#[tokio::test]
async fn a_program_that_shows_briefs_says_so_when_it_asks_for_a_task_and_only_then() {
    let (mut c, server) = scripted(vec![
        documented(
            r#"{"op":"claim_task_leased","id":"t2","owner":"pc/alice","expected_version":0,"ttl":300,"shows_brief":true}"#,
            r#"{"claimed":true,"lease_until":1766275500}"#,
        ),
        (
            r#"{"op":"reclaim_expired","id":"t2","owner":"pc/bob","version":1,"ttl":300,"shows_brief":true}"#,
            r#"{"reclaimed":true,"lease_until":1766275800}"#,
        ),
        (
            r#"{"op":"renew_lease","id":"t2","owner":"pc/bob","version":2,"ttl":300}"#,
            r#"{"extended":true,"lease_until":1766275900}"#,
        ),
        (
            r#"{"op":"release_task","id":"t2","owner":"pc/bob","version":2}"#,
            r#"{"released":true}"#,
        ),
    ])
    .await;
    c.show_briefs();
    assert!(c.claim_task_leased("t2", "pc/alice", 0, 300).await.unwrap());
    assert!(c.reclaim_expired("t2", "pc/bob", 1, 300).await.unwrap());
    assert!(c.renew_lease("t2", "pc/bob", 2, 300).await.unwrap());
    assert!(c.release_task("t2", "pc/bob", 2).await.unwrap());
    finish(c, server);
}

#[tokio::test]
async fn fenced_notes_and_endings_are_sent_and_read_as_documented() {
    let fenced = r#"{"op":"insert_note_fenced","id":"n2","ts":5,"author":"oakprow","kind":"observation","body":"...","task":"t1","owner":"oakprow","version":1}"#;
    let done = r#"{"op":"finish_task","id":"t1","owner":"oakprow","version":1,"outcome":"done"}"#;
    let failed =
        r#"{"op":"finish_task","id":"t1","owner":"oakprow","version":1,"outcome":"failed"}"#;
    let release = r#"{"op":"release_task","id":"t1","owner":"oakprow","version":1}"#;
    let (mut c, server) = scripted(vec![
        documented(fenced, r#"{"written":true}"#),
        (fenced, r#"{"written":false}"#),
        documented(done, r#"{"finished":true}"#),
        (done, r#"{"finished":false}"#),
        (failed, r#"{"finished":true}"#),
        documented(release, r#"{"released":true}"#),
        (release, r#"{"released":false}"#),
    ])
    .await;
    let note = Note::new("n2", 5, "oakprow", "observation", "...");
    for want in [true, false] {
        let got = c.insert_note_fenced(&note, "t1", "oakprow", 1).await;
        assert_eq!(got.unwrap(), want);
    }
    for want in [true, false] {
        let got = c.finish_task("t1", "oakprow", 1, "done").await.unwrap();
        assert_eq!(got, want);
    }
    assert!(c.finish_task("t1", "oakprow", 1, "failed").await.unwrap());
    for want in [true, false] {
        assert_eq!(c.release_task("t1", "oakprow", 1).await.unwrap(), want);
    }
    finish(c, server);
}

#[tokio::test]
async fn an_error_reply_carries_the_servers_text_and_the_connection_stays_open() {
    let (mut c, server) = scripted(vec![
        (
            r#"{"op":"claim_task_leased","id":"t1","owner":"a","expected_version":0,"ttl":-1}"#,
            r#"{"error":"ttl must not be negative"}"#,
        ),
        documented(r#"{"op":"count_notes"}"#, r#"{"count":1}"#),
    ])
    .await;
    let err = c.claim_task_leased("t1", "a", 0, -1).await.unwrap_err();
    assert!(
        matches!(&err, Error::Server(m) if m == "ttl must not be negative"),
        "{err:?}"
    );
    assert!(c.is_usable());
    assert_eq!(c.count_notes().await.unwrap(), 1);
    finish(c, server);
}

#[tokio::test]
async fn a_reply_of_the_wrong_shape_is_a_protocol_error() {
    let count = r#"{"op":"count_notes"}"#;
    let (mut c, server) = scripted(vec![
        (count, "not json"),
        (count, r#"{"claimed":true}"#),
        (count, r#"{"count":-1}"#),
        (count, r#"{"count":1}"#),
    ])
    .await;
    for _ in 0..3 {
        let err = c.count_notes().await.unwrap_err();
        assert!(matches!(err, Error::Protocol(_)), "{err:?}");
    }
    assert_eq!(c.count_notes().await.unwrap(), 1);
    finish(c, server);
}

#[tokio::test]
async fn a_write_succeeds_only_on_ok_true() {
    let insert = r#"{"op":"insert_task","id":"t1","title":"x"}"#;
    let (mut c, server) = scripted(vec![
        (insert, r#"{"claimed":true}"#),
        (insert, r#"{"ok":false}"#),
        (insert, r#"{"ok":true}"#),
    ])
    .await;
    for _ in 0..2 {
        let got = c.insert_task("t1", "x").await;
        assert!(matches!(got, Err(Error::Protocol(_))), "{got:?}");
    }
    c.insert_task("t1", "x").await.unwrap();
    finish(c, server);
}

#[tokio::test]
async fn a_reply_cut_off_before_its_newline_is_closed_not_an_answer() {
    for bytes in [&b""[..], b"{\"cou", b"{\"count\":1}"] {
        let mut c = raw(bytes).await;
        let got = c.count_notes().await;
        assert!(matches!(got, Err(Error::Closed)), "{bytes:?}: {got:?}");
        assert!(!c.is_usable());
        let next = c.count_notes().await;
        assert!(matches!(next, Err(Error::Interrupted)), "{next:?}");
    }
}

#[tokio::test]
async fn a_reply_that_is_not_utf8_is_invalid_data_and_keeps_no_bytes() {
    let mut c = raw(b"{\"count\":\xff}\n").await;
    match c.count_notes().await {
        Err(Error::Io(e)) => {
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);
            assert!(e.get_ref().unwrap().is::<std::str::Utf8Error>(), "{e:?}");
        }
        got => panic!("{got:?}"),
    }
}

/// `{"count":1}` is 11 bytes before its newline.
const COUNT_REPLY: &[u8] = b"{\"count\":1}\n";

#[tokio::test]
async fn a_reply_under_or_at_the_limit_is_read() {
    for limit in [12, 11] {
        let mut c = raw(COUNT_REPLY).await;
        c.set_reply_limit(Some(limit));
        assert_eq!(c.count_notes().await.unwrap(), 1, "limit {limit}");
        assert!(c.is_usable());
    }
}

#[tokio::test]
async fn a_reply_over_the_limit_is_refused_and_the_connection_is_unusable() {
    let mut c = raw(COUNT_REPLY).await;
    c.set_reply_limit(Some(10));
    let got = c.count_notes().await;
    assert!(
        matches!(got, Err(Error::ReplyTooLarge { limit: 10 })),
        "{got:?}"
    );
    assert!(!c.is_usable());
    let next = c.count_notes().await;
    assert!(matches!(next, Err(Error::Interrupted)), "{next:?}");
}

#[tokio::test]
async fn reading_stops_at_the_limit_without_waiting_for_the_newline() {
    let (addr, server) = listen(|mut stream| {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        stream.write_all(b"{\"count\":1}").unwrap();
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "");
    });
    let mut c = Client::connect(addr).await.unwrap();
    c.set_reply_limit(Some(10));
    let got = tokio::time::timeout(Duration::from_secs(5), c.count_notes())
        .await
        .expect("the client must not wait for the rest of the reply");
    assert!(
        matches!(got, Err(Error::ReplyTooLarge { limit: 10 })),
        "{got:?}"
    );
    finish(c, server);
}

#[tokio::test]
async fn a_limit_that_cuts_a_character_in_two_still_says_too_large() {
    let mut c = raw("{\"error\":\"\u{e9}\"}\n".as_bytes()).await;
    c.set_reply_limit(Some(10));
    let got = c.count_notes().await;
    assert!(
        matches!(got, Err(Error::ReplyTooLarge { limit: 10 })),
        "{got:?}"
    );
}

#[tokio::test]
async fn a_reply_cut_off_in_the_middle_of_a_character_is_closed() {
    // The reply is cut off after the first byte of "é" (0xC3 0xA9), before its newline.
    for limit in [None, Some(100)] {
        let mut c = raw(b"{\"error\":\"\xC3").await;
        c.set_reply_limit(limit);
        let got = c.count_notes().await;
        assert!(matches!(got, Err(Error::Closed)), "{limit:?}: {got:?}");
        assert!(!c.is_usable());
    }
}

#[tokio::test]
async fn a_reply_cut_off_within_the_limit_is_closed() {
    let mut c = raw(b"{\"count\":1}").await;
    c.set_reply_limit(Some(11));
    let got = c.count_notes().await;
    assert!(matches!(got, Err(Error::Closed)), "{got:?}");
}

#[tokio::test]
async fn the_limit_counts_each_reply_on_its_own() {
    let count = r#"{"op":"count_notes"}"#;
    let (mut c, server) =
        scripted(vec![(count, r#"{"count":1}"#), (count, r#"{"count":2}"#)]).await;
    c.set_reply_limit(Some(11));
    assert_eq!(c.count_notes().await.unwrap(), 1);
    assert_eq!(c.count_notes().await.unwrap(), 2);
    finish(c, server);
}

#[tokio::test]
async fn a_long_reply_is_read_when_there_is_no_limit() {
    let long = format!("{{\"count\":1,\"pad\":\"{}\"}}\n", "x".repeat(2 << 20));
    let long: &'static [u8] = long.leak().as_bytes();
    let mut never_set = raw(long).await;
    assert_eq!(never_set.count_notes().await.unwrap(), 1);
    let mut cleared = raw(long).await;
    cleared.set_reply_limit(Some(10));
    cleared.set_reply_limit(None);
    assert_eq!(cleared.count_notes().await.unwrap(), 1);
}

#[tokio::test]
async fn an_error_reply_with_a_code_is_a_refusal_and_the_connection_stays_open() {
    let insert = r#"{"op":"insert_task","id":"t1","title":"x"}"#;
    let (mut c, server) = scripted(vec![
        (insert, r#"{"error":"no zero bytes","code":"invalid"}"#),
        (insert, r#"{"error":"later","code":"a_word_from_later"}"#),
        (insert, r#"{"error":"odd","code":7}"#),
        (insert, r#"{"ok":true}"#),
    ])
    .await;
    for (word, text) in [("invalid", "no zero bytes"), ("a_word_from_later", "later")] {
        let err = c.insert_task("t1", "x").await.unwrap_err();
        assert!(
            matches!(&err, Error::Refused { code, message } if code == word && message == text),
            "{err:?}"
        );
        assert_eq!(err.to_string(), format!("server: {text}"));
    }
    let err = c.insert_task("t1", "x").await.unwrap_err();
    assert!(matches!(&err, Error::Server(m) if m == "odd"), "{err:?}");
    c.insert_task("t1", "x").await.unwrap();
    finish(c, server);
}

const REPORT: &str = r#"{"op":"report_failure","id":"f1","task":"t1","claim_version":1,"kind":"test","author":"pc/alice","summary":"the login test timed out","start_commit":"3f2a9c1","fingerprint":"login-timeout","files":[{"name":"src/login.rs","hash":"9b1c","size":812}],"parent":null}"#;

fn login_failure() -> Failure {
    let mut f = Failure::new(
        "f1",
        "t1",
        1,
        "test",
        "pc/alice",
        "the login test timed out",
    );
    f.start_commit = "3f2a9c1".into();
    f.fingerprint = "login-timeout".into();
    f.files = vec![FailureFile::new("src/login.rs", "9b1c", 812)];
    f
}

#[tokio::test]
async fn failures_are_sent_and_read() {
    const LISTED: &str = r#"{"failures":[{"id":"f1","task":"t1","claim_version":1,"kind":"test","author":"pc/alice","ts":7,"start_commit":"3f2a9c1","fingerprint":"login-timeout","summary":"the login test timed out","files":[{"name":"src/login.rs","hash":"9b1c","size":812}],"parent":"f0"}]}"#;
    let (mut c, server) = scripted(vec![
        documented(REPORT, r#"{"ok":true}"#),
        (r#"{"op":"get_failure","id":"f1"}"#, r#"{"failure":null}"#),
        (r#"{"op":"list_failures"}"#, r#"{"failures":[]}"#),
        (r#"{"op":"list_failures","task":"t1","limit":5}"#, LISTED),
    ])
    .await;
    c.report_failure(&login_failure()).await.unwrap();
    assert_eq!(c.get_failure("f1").await.unwrap(), None);
    let mut filter = FailureFilter::default();
    assert_eq!(c.list_failures(&filter).await.unwrap(), []);
    (filter.task, filter.limit) = (Some("t1".into()), Some(5));
    let mut expected = login_failure();
    (expected.ts, expected.parent) = (7, Some("f0".into()));
    assert_eq!(c.list_failures(&filter).await.unwrap(), [expected]);
    finish(c, server);
}

#[tokio::test]
async fn last_notes_are_sent_and_read() {
    const REPLY: &str = r#"{"notes":[{"id":"n2","ts":20,"author":"ann","kind":"decision","task":"t1","received_at":21,"body_start":"newer","body_bytes":5}]}"#;
    let (mut c, server) = scripted(vec![
        (r#"{"op":"list_last_notes"}"#, REPLY),
        (
            r#"{"op":"list_last_notes"}"#,
            r#"{"error":"bad request: unknown variant `list_last_notes`, expected one of `insert_note`, `insert_task` at line 1 column 18"}"#,
        ),
    ])
    .await;
    let got = c.list_last_notes().await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(
        (got[0].id.as_str(), got[0].task.as_deref()),
        ("n2", Some("t1"))
    );
    let old = c.list_last_notes().await.unwrap_err();
    assert!(matches!(&old, Error::Server(m) if m.contains("unknown variant `list_last_notes`")));
    finish(c, server);
}

#[tokio::test]
async fn a_server_that_is_too_old_for_failures_is_an_error_and_the_connection_stays_open() {
    let (mut c, server) = scripted(vec![
        (
            REPORT,
            r#"{"error":"bad request: unknown variant `report_failure`, expected one of `insert_note`"}"#,
        ),
        (
            r#"{"op":"list_failures"}"#,
            r#"{"error":"bad request: unknown variant `list_failures`, expected one of `insert_note`"}"#,
        ),
        (
            r#"{"op":"get_failure","id":"f1"}"#,
            r#"{"error":"bad request: unknown variant `get_failure`, expected one of `insert_note`"}"#,
        ),
    ])
    .await;
    let all = FailureFilter::default();
    for (result, op) in [
        (c.report_failure(&login_failure()).await, "report_failure"),
        (c.list_failures(&all).await.map(|_| ()), "list_failures"),
        (c.get_failure("f1").await.map(|_| ()), "get_failure"),
    ] {
        let unknown = format!("unknown variant `{op}`");
        assert!(
            matches!(&result, Err(Error::Server(m)) if m.contains(&unknown)),
            "{result:?}"
        );
    }
    assert!(c.is_usable());
    finish(c, server);
}

const EVENT: &str = r#"{"op":"add_failure_event","id":"e1","failure":"f1","what":"solved","author":"pc/alice","result":"raised the timeout"}"#;
const LESSON: &str = r#"{"op":"propose_lesson","id":"l1","failure":"f1","repo":"web","paths":["src/login.rs"],"text":"The login test needs 30 seconds on a slow machine.","test":"login_waits"}"#;

fn login_event() -> FailureEvent {
    FailureEvent::new("e1", "f1", "solved", "pc/alice", "raised the timeout")
}

fn login_lesson() -> Lesson {
    let text = "The login test needs 30 seconds on a slow machine.";
    let mut lesson = Lesson::new("l1", "f1", "web", vec!["src/login.rs".into()], text);
    lesson.test = Some("login_waits".into());
    lesson
}

#[tokio::test]
async fn events_and_lessons_are_sent_and_lessons_read() {
    let (mut c, server) = scripted(vec![
        documented(EVENT, r#"{"ok":true}"#),
        documented(LESSON, r#"{"ok":true}"#),
        (r#"{"op":"list_lessons","repo":"web"}"#, r#"{"lessons":[]}"#),
        (
            r#"{"op":"list_lessons","repo":"web","paths":["src/login.rs"],"after":"l0","limit":5}"#,
            r#"{"lessons":[{"id":"l1","failure":"f1","repo":"web","paths":["src/login.rs"],"text":"The login test needs 30 seconds on a slow machine.","test":"login_waits","state":"active","times_shown":3,"times_failed_after":1}]}"#,
        ),
    ])
    .await;
    c.add_failure_event(&login_event()).await.unwrap();
    c.propose_lesson(&login_lesson()).await.unwrap();
    let mut filter = LessonFilter::new("web");
    assert_eq!(c.list_lessons(&filter).await.unwrap(), []);
    filter.paths = vec!["src/login.rs".into()];
    (filter.after, filter.limit) = (Some("l0".into()), Some(5));
    let mut expected = login_lesson();
    expected.state = "active".into();
    (expected.times_shown, expected.times_failed_after) = (3, 1);
    assert_eq!(c.list_lessons(&filter).await.unwrap(), [expected]);
    finish(c, server);
}

#[tokio::test]
async fn a_server_that_is_too_old_for_lessons_is_an_error_and_the_connection_stays_open() {
    let (mut c, server) = scripted(vec![
        (
            EVENT,
            r#"{"error":"bad request: unknown variant `add_failure_event`, expected one of `insert_note`"}"#,
        ),
        (
            LESSON,
            r#"{"error":"bad request: unknown variant `propose_lesson`, expected one of `insert_note`"}"#,
        ),
        (
            r#"{"op":"list_lessons","repo":"web"}"#,
            r#"{"error":"bad request: unknown variant `list_lessons`, expected one of `insert_note`"}"#,
        ),
    ])
    .await;
    let web = LessonFilter::new("web");
    for (result, op) in [
        (
            c.add_failure_event(&login_event()).await,
            "add_failure_event",
        ),
        (c.propose_lesson(&login_lesson()).await, "propose_lesson"),
        (c.list_lessons(&web).await.map(|_| ()), "list_lessons"),
    ] {
        let unknown = format!("unknown variant `{op}`");
        assert!(
            matches!(&result, Err(Error::Server(m)) if m.contains(&unknown)),
            "{result:?}"
        );
    }
    assert!(c.is_usable());
    finish(c, server);
}

#[tokio::test]
async fn a_lesson_is_read_and_the_approved_ones_shown() {
    let record = r#"{"id":"l1","failure":"f1","repo":"web","paths":["src/a.rs"],"text":"check it","test":"t_login","state":"new","times_shown":1,"times_failed_after":0}"#;
    let one_reply: &'static str = Box::leak(format!(r#"{{"lesson":{record}}}"#).into_boxed_str());
    let list_reply: &'static str =
        Box::leak(format!(r#"{{"lessons":[{record}]}}"#).into_boxed_str());
    let old = r#"{"error":"bad request: unknown variant `show_lessons`, expected one of `insert_note`, `insert_task` at line 1 column 1"}"#;
    let show = r#"{"op":"show_lessons","repo":"web"}"#;
    let (mut c, server) = scripted(vec![
        (r#"{"op":"get_lesson","id":"l1"}"#, one_reply),
        (r#"{"op":"get_lesson","id":"nope"}"#, r#"{"lesson":null}"#),
        (show, list_reply),
        (show, old),
    ])
    .await;
    let mut lesson = Lesson::new("l1", "f1", "web", vec!["src/a.rs".into()], "check it");
    lesson.test = Some("t_login".into());
    lesson.times_shown = 1;
    assert_eq!(c.get_lesson("l1").await.unwrap(), Some(lesson.clone()));
    assert_eq!(c.get_lesson("nope").await.unwrap(), None);
    assert_eq!(c.show_lessons("web").await.unwrap(), [lesson]);
    let err = c.show_lessons("web").await.unwrap_err();
    assert!(matches!(&err, Error::Server(_)), "{err:?}");
    assert!(c.is_usable());
    finish(c, server);
}

#[tokio::test]
async fn a_reply_missing_its_key_is_a_protocol_error_even_for_an_option() {
    let get = r#"{"op":"get_note","id":"n1"}"#;
    let (mut c, server) = scripted(vec![(get, r#"{}"#), (get, r#"{"note":null}"#)]).await;
    let got = c.get_note("n1").await;
    assert!(matches!(got, Err(Error::Protocol(_))), "{got:?}");
    assert!(c.is_usable());
    assert_eq!(c.get_note("n1").await.unwrap(), None);
    finish(c, server);
}

#[tokio::test]
async fn a_fenced_note_keeps_its_author_apart_from_the_claim_owner() {
    let fenced = r#"{"op":"insert_note_fenced","id":"n2","ts":5,"author":"server/lead","kind":"observation","body":"...","task":"t1","owner":"pc/ann","version":1}"#;
    let (mut c, server) = scripted(vec![(fenced, r#"{"written":true}"#)]).await;
    let note = Note::new("n2", 5, "server/lead", "observation", "...");
    assert!(
        c.insert_note_fenced(&note, "t1", "pc/ann", 1)
            .await
            .unwrap()
    );
    finish(c, server);
}

#[tokio::test]
async fn a_reply_limit_of_usize_max_still_reads_the_reply() {
    let mut c = raw(COUNT_REPLY).await;
    c.set_reply_limit(Some(usize::MAX));
    assert_eq!(c.count_notes().await.unwrap(), 1);
    assert!(c.is_usable());
}

#[tokio::test]
async fn a_failure_sends_all_of_its_files() {
    let report = r#"{"op":"report_failure","id":"f1","task":"t1","claim_version":1,"kind":"test","author":"ann","summary":"broke","start_commit":"","fingerprint":"","files":[{"name":"a.rs","hash":"h1","size":1},{"name":"b.rs","hash":"h2","size":2}],"parent":null}"#;
    let (mut c, server) = scripted(vec![(report, r#"{"ok":true}"#)]).await;
    let mut f = Failure::new("f1", "t1", 1, "test", "ann", "broke");
    f.files = vec![
        FailureFile::new("a.rs", "h1", 1),
        FailureFile::new("b.rs", "h2", 2),
    ];
    c.report_failure(&f).await.unwrap();
    finish(c, server);
}

#[tokio::test]
async fn a_lesson_sends_all_of_its_paths() {
    let lesson = r#"{"op":"propose_lesson","id":"l1","failure":"f1","repo":"web","paths":["src/a.rs","src/b.rs"],"text":"check both","test":null}"#;
    let (mut c, server) = scripted(vec![(lesson, r#"{"ok":true}"#)]).await;
    let l = Lesson::new(
        "l1",
        "f1",
        "web",
        vec!["src/a.rs".into(), "src/b.rs".into()],
        "check both",
    );
    c.propose_lesson(&l).await.unwrap();
    finish(c, server);
}

#[tokio::test]
async fn an_empty_filter_string_is_still_sent() {
    let (mut c, server) = scripted(vec![
        (
            r#"{"op":"list_recent_notes","author":""}"#,
            r#"{"notes":[]}"#,
        ),
        (r#"{"op":"list_recent_notes","kind":""}"#, r#"{"notes":[]}"#),
        (r#"{"op":"list_failures","task":""}"#, r#"{"failures":[]}"#),
        (
            r#"{"op":"list_lessons","repo":"web","after":""}"#,
            r#"{"lessons":[]}"#,
        ),
        (r#"{"op":"list_tasks","state":""}"#, r#"{"tasks":[]}"#),
    ])
    .await;
    let mut notes = NoteFilter::default();
    notes.author = Some(String::new());
    assert_eq!(c.list_recent_notes(&notes).await.unwrap(), []);
    let mut notes = NoteFilter::default();
    notes.kind = Some(String::new());
    assert_eq!(c.list_recent_notes(&notes).await.unwrap(), []);
    let mut failures = FailureFilter::default();
    failures.task = Some(String::new());
    assert_eq!(c.list_failures(&failures).await.unwrap(), []);
    let mut lessons = LessonFilter::new("web");
    lessons.after = Some(String::new());
    assert_eq!(c.list_lessons(&lessons).await.unwrap(), []);
    assert_eq!(c.list_tasks(Some("")).await.unwrap(), []);
    finish(c, server);
}

#[tokio::test]
async fn a_lesson_filter_with_limit_zero_sends_it() {
    let (mut c, server) = scripted(vec![(
        r#"{"op":"list_lessons","repo":"web","limit":0}"#,
        r#"{"lessons":[]}"#,
    )])
    .await;
    let mut filter = LessonFilter::new("web");
    filter.limit = Some(0);
    assert_eq!(c.list_lessons(&filter).await.unwrap(), []);
    finish(c, server);
}

#[tokio::test]
async fn a_new_task_sends_empty_optional_texts() {
    let request = r#"{"op":"create_task","id":"t1","title":"x","created_by":"lead","brief":"","repo":"","assignee":""}"#;
    let (mut c, server) = scripted(vec![(request, r#"{"created":true}"#)]).await;
    let mut task = NewTask::new("t1", "x", "lead");
    task.brief = Some(String::new());
    task.repo = Some(String::new());
    task.assignee = Some(String::new());
    assert!(c.create_task(&task).await.unwrap().created);
    finish(c, server);
}

#[tokio::test]
async fn the_bool_lease_calls_still_grant_without_a_lease_until() {
    let (mut c, server) = scripted(vec![
        (
            r#"{"op":"claim_task_leased","id":"t1","owner":"a","expected_version":0,"ttl":60}"#,
            r#"{"claimed":true}"#,
        ),
        (
            r#"{"op":"renew_lease","id":"t1","owner":"a","version":1,"ttl":60}"#,
            r#"{"extended":true}"#,
        ),
        (
            r#"{"op":"reclaim_expired","id":"t1","owner":"b","version":1,"ttl":60}"#,
            r#"{"reclaimed":true}"#,
        ),
    ])
    .await;
    assert!(c.claim_task_leased("t1", "a", 0, 60).await.unwrap());
    assert!(c.renew_lease("t1", "a", 1, 60).await.unwrap());
    assert!(c.reclaim_expired("t1", "b", 1, 60).await.unwrap());
    finish(c, server);
}

/// What a program that keeps a connection asks before it sends on it again.
#[tokio::test]
async fn a_connection_that_the_server_has_closed_is_seen_as_closed() {
    let (hang_up, wait) = std::sync::mpsc::channel::<()>();
    let (addr, server) = listen(move |stream| {
        wait.recv().unwrap();
        drop(stream);
    });
    let c = Client::connect(addr).await.unwrap();
    tokio::task::yield_now().await;
    assert!(!c.is_closed_by_server(), "open and quiet");
    hang_up.send(()).unwrap();
    server.join().unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(c.is_closed_by_server());
}

/// A server that closes with a request unread resets the connection.
#[tokio::test]
async fn a_connection_that_the_server_has_reset_is_seen_as_closed() {
    let (addr, server) = listen(|stream| {
        stream.peek(&mut [0]).unwrap();
    });
    let mut c = Client::connect(addr).await.unwrap();
    // Sends the request and does not wait, so that the reset is not read as a reply.
    {
        let mut request = pin!(c.get_note("n1"));
        let mut context = Context::from_waker(Waker::noop());
        assert!(request.as_mut().poll(&mut context).is_pending());
    }
    server.join().unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(c.is_closed_by_server());
}

#[tokio::test]
async fn a_connection_with_bytes_waiting_to_be_read_is_not_seen_as_closed() {
    let (sent, is_sent) = std::sync::mpsc::channel::<()>();
    let (addr, server) = listen(move |mut stream| {
        stream.write_all(b"{\"note\":null}\n").unwrap();
        sent.send(()).unwrap();
        let mut request = String::new();
        BufReader::new(stream).read_line(&mut request).unwrap();
    });
    let mut c = Client::connect(addr).await.unwrap();
    is_sent.recv().unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!c.is_closed_by_server());
    // None of it was taken.
    assert_eq!(c.get_note("n1").await.unwrap(), None);
    server.join().unwrap();
}

#[tokio::test]
async fn the_servers_time_is_asked_for_with_the_tasks() {
    let (mut c, server) = scripted(vec![
        (
            r#"{"op":"list_tasks","state":"claimed","with_time":true}"#,
            r#"{"tasks":[{"id":"t2","title":"fix CI","state":"claimed","owner":"oakprow","version":3,"lease_until":1766275500}],"time":1766275600}"#,
        ),
        // A server up to `0.2.0-alpha.3` does not know the field and gives no time.
        (r#"{"op":"list_tasks","with_time":true}"#, r#"{"tasks":[]}"#),
        (r#"{"op":"list_tasks","with_time":true}"#, r#"{"tasks":[],"time":-1}"#),
        (r#"{"op":"list_tasks","with_time":true}"#, r#"{"tasks":[],"time":"now"}"#),
    ])
    .await;
    let claimed = c.list_tasks_with_time(Some("claimed")).await.unwrap();
    assert_eq!(claimed.server_time, Some(1_766_275_600));
    assert_eq!(claimed.tasks.len(), 1);
    assert_eq!(claimed.tasks[0].lease_until, Some(1_766_275_500));
    let old = c.list_tasks_with_time(None).await.unwrap();
    assert_eq!((old.tasks, old.server_time), (Vec::new(), None));
    for _ in 0..2 {
        let broken = c.list_tasks_with_time(None).await;
        assert!(matches!(broken, Err(Error::Protocol(_))), "{broken:?}");
    }
    finish(c, server);
}
