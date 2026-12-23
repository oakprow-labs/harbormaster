//! The client against a hand-written server that shares no code with harbormaster.
//! It checks every request line and answers with fixed lines. Exchanges given to
//! `documented` must appear in docs/USAGE.md. The rest are written by hand and
//! not compared with that file, among them every `get_note`, `search_notes`,
//! `search_notes_pattern`, `get_task` and `list_tasks`, whose replies USAGE.md
//! abbreviates with `...`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread::JoinHandle;
use std::time::Duration;

use harbormaster_client::{Client, Error, Note, Task};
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
            r#"{"task":{"id":"t1","title":"x","state":"open","owner":null,"version":0,"lease_until":null,"repo":"org/app","assignee":"pc","created_by":"lead","created_at":1766275200,"updated_at":1766275300,"brief":"do this"}}"#,
        ),
        (
            get_task,
            r#"{"task":{"id":"t1","title":"x","state":"open","owner":null,"version":0,"lease_until":null}}"#,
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
    let t = c.get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.repo, t.assignee, t.created_by), (None, None, None));
    assert_eq!((t.created_at, t.updated_at, t.brief), (None, None, None));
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
