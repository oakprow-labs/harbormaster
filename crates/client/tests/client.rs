use std::sync::Arc;

use crewlog::{Store, connect};
use harbormaster::{Server, WriterQueue};
use harbormaster_client::{
    Client, Created, Error, Failure, FailureFile, FailureFilter, NewTask, Note, NoteFilter,
    NoteSummary,
};

async fn start() -> Client {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    let server = Server::bind("127.0.0.1:0", WriterQueue::new(Arc::new(db)))
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    Client::connect(addr).await.unwrap()
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .try_into()
        .unwrap()
}

#[tokio::test]
async fn notes_round_trip_and_can_be_counted_and_searched() {
    let mut c = start().await;
    c.insert_note(&Note::new("n1", 5, "a", "decision", "use plain WAL"))
        .await
        .unwrap();
    c.insert_note(&Note::new("n2", 6, "b", "observation", "mvcc is opt-in"))
        .await
        .unwrap();
    let n = c.get_note("n1").await.unwrap().unwrap();
    assert_eq!((n.id.as_str(), n.ts, n.author.as_str()), ("n1", 5, "a"));
    assert_eq!(n.body, "use plain WAL");
    assert!(c.get_note("zz").await.unwrap().is_none());
    assert_eq!(c.count_notes().await.unwrap(), 2);
    let hits = c.search_notes("WAL").await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "n1");
    assert_eq!(c.search_notes_pattern("%opt-in").await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_repeated_note_id_is_a_no_op_and_the_first_note_stays() {
    let mut c = start().await;
    c.insert_note(&Note::new("n1", 1, "a", "k", "first"))
        .await
        .unwrap();
    c.insert_note(&Note::new("n1", 2, "b", "k", "second"))
        .await
        .unwrap();
    assert_eq!(c.count_notes().await.unwrap(), 1);
    assert_eq!(c.get_note("n1").await.unwrap().unwrap().body, "first");
}

fn filter(author: Option<&str>, kind: Option<&str>, limit: Option<i64>) -> NoteFilter {
    let mut filter = NoteFilter::default();
    filter.author = author.map(Into::into);
    filter.kind = kind.map(Into::into);
    filter.limit = limit;
    filter
}

#[tokio::test]
async fn recent_notes_round_trip_newest_first_with_filters_and_a_limit() {
    let mut c = start().await;
    for (id, ts, author, kind) in [
        ("a", 10, "ann", "decision"),
        ("b", 20, "bob", "observation"),
        ("c", 20, "ann", "decision"),
        ("d", 5, "bob", "decision"),
    ] {
        c.insert_note(&Note::new(id, ts, author, kind, format!("body {id}")))
            .await
            .unwrap();
    }
    let listed = c.list_recent_notes(&NoteFilter::default()).await.unwrap();
    let c_note = &listed[0];
    assert_eq!(
        (c_note.body_start.as_str(), c_note.body_bytes),
        ("body c", 6)
    );
    assert!(c_note.received_at.is_some() && c_note.task.is_none());
    let ids = |v: Vec<NoteSummary>| v.into_iter().map(|n| n.id).collect::<Vec<_>>();
    assert_eq!(
        ids(c
            .list_recent_notes(&filter(None, None, None))
            .await
            .unwrap()),
        ["c", "b", "a", "d"]
    );
    assert_eq!(
        ids(c
            .list_recent_notes(&filter(Some("ann"), None, None))
            .await
            .unwrap()),
        ["c", "a"]
    );
    assert_eq!(
        ids(c
            .list_recent_notes(&filter(None, Some("decision"), None))
            .await
            .unwrap()),
        ["c", "a", "d"]
    );
    assert_eq!(
        ids(c
            .list_recent_notes(&filter(Some("bob"), Some("decision"), Some(1)))
            .await
            .unwrap()),
        ["d"]
    );
    assert!(
        c.list_recent_notes(&filter(None, None, Some(0)))
            .await
            .unwrap()
            .is_empty()
    );
    for limit in [-1, 201] {
        let err = c
            .list_recent_notes(&filter(None, None, Some(limit)))
            .await
            .unwrap_err();
        assert!(
            matches!(&err, Error::Refused { code, .. } if code == "invalid"),
            "{limit}: {err:?}"
        );
    }
}

#[tokio::test]
async fn tasks_are_claimed_with_a_version_check() {
    let mut c = start().await;
    c.insert_task("t1", "write the client").await.unwrap();
    let t = c.get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.state.as_str(), t.version), ("open", 0));
    assert_eq!(t.owner, None);
    assert_eq!(t.lease_until, None);
    assert!(
        !c.claim_task_leased("t1", "a", 7, 60).await.unwrap(),
        "stale version"
    );
    assert!(c.claim_task_leased("t1", "a", 0, 60).await.unwrap());
    let t = c.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (t.state.as_str(), t.owner.as_deref(), t.version),
        ("claimed", Some("a"), 1)
    );
    assert!(c.get_task("nope").await.unwrap().is_none());
}

#[tokio::test]
async fn a_lease_is_claimed_renewed_and_reclaimed_once_expired() {
    let mut c = start().await;
    c.insert_task("t1", "x").await.unwrap();
    assert!(c.claim_task_leased("t1", "a", 0, 3600).await.unwrap());
    let until = c
        .get_task("t1")
        .await
        .unwrap()
        .unwrap()
        .lease_until
        .unwrap();
    assert!(until > now(), "the lease runs into the future");
    assert!(c.renew_lease("t1", "a", 1, 7200).await.unwrap());
    assert!(
        !c.renew_lease("t1", "b", 1, 7200).await.unwrap(),
        "only the owner renews"
    );
    assert!(
        !c.reclaim_expired("t1", "b", 1, 60).await.unwrap(),
        "a live lease cannot be reclaimed"
    );

    c.insert_task("t2", "y").await.unwrap();
    assert!(c.claim_task_leased("t2", "a", 0, 0).await.unwrap());
    assert!(
        !c.reclaim_expired("t2", "b", 0, 60).await.unwrap(),
        "stale version"
    );
    assert!(
        c.reclaim_expired("t2", "b", 1, 60).await.unwrap(),
        "ttl 0 is expired at once"
    );
    let t = c.get_task("t2").await.unwrap().unwrap();
    assert_eq!((t.owner.as_deref(), t.version), (Some("b"), 2));
    assert!(
        !c.renew_lease("t2", "b", 1, 60).await.unwrap(),
        "stale version"
    );
}

#[tokio::test]
async fn lease_calls_can_return_when_the_lease_ends() {
    let mut c = start().await;
    c.insert_task("t1", "x").await.unwrap();

    let claim = c.claim_task_leased_until("t1", "a", 0, 3600).await.unwrap();
    let stored = c.get_task("t1").await.unwrap().unwrap().lease_until;
    assert!(claim.granted);
    assert_eq!(claim.lease_until, stored);
    assert!(stored.unwrap() > now());

    let renewed = c.renew_lease_until("t1", "a", 1, 0).await.unwrap();
    let stored = c.get_task("t1").await.unwrap().unwrap().lease_until;
    assert!(renewed.granted);
    assert_eq!(renewed.lease_until, stored);

    let taken = c.reclaim_expired_until("t1", "b", 1, 60).await.unwrap();
    let stored = c.get_task("t1").await.unwrap().unwrap().lease_until;
    assert!(taken.granted);
    assert_eq!(taken.lease_until, stored);

    let refused = c.renew_lease_until("t1", "a", 1, 60).await.unwrap();
    assert!(!refused.granted);
    assert_eq!(refused.lease_until, None);
}

#[tokio::test]
async fn a_server_that_sends_no_lease_until_still_grants_the_lease() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (r, mut w) = socket.into_split();
        let mut lines = BufReader::new(r).lines();
        lines.next_line().await.unwrap();
        w.write_all(b"{\"claimed\":true}\n").await.unwrap();
    });
    let mut c = Client::connect(addr).await.unwrap();
    let claim = c.claim_task_leased_until("t1", "a", 0, 60).await.unwrap();
    assert!(claim.granted);
    assert_eq!(claim.lease_until, None);
}

#[tokio::test]
async fn a_negative_ttl_is_a_server_error() {
    let mut c = start().await;
    c.insert_task("t1", "x").await.unwrap();
    let err = c.claim_task_leased("t1", "a", 0, -1).await.unwrap_err();
    assert!(matches!(err, Error::Server(_)), "{err:?}");
    assert_eq!(
        c.count_notes().await.unwrap(),
        0,
        "the connection stays usable"
    );
}

#[tokio::test]
async fn a_closed_server_connection_is_an_io_or_protocol_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (s, _) = listener.accept().await.unwrap();
        drop(s);
    });
    let mut c = Client::connect(addr).await.unwrap();
    let err = c.count_notes().await.unwrap_err();
    assert!(matches!(err, Error::Io(_) | Error::Closed), "{err:?}");
}

#[tokio::test]
async fn connecting_to_nothing_fails() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    assert!(matches!(Client::connect(addr).await, Err(Error::Io(_))));
}

async fn slow_stub() -> std::net::SocketAddr {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (r, mut w) = stream.into_split();
        let mut lines = BufReader::new(r).lines();
        while let Some(line) = lines.next_line().await.unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            let reply = if line.contains("count_notes") {
                "{\"count\":1}\n"
            } else {
                "{\"count\":2}\n"
            };
            w.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    addr
}

#[tokio::test]
async fn a_call_dropped_mid_flight_poisons_the_client_instead_of_misreading_replies() {
    let mut c = Client::connect(slow_stub().await).await.unwrap();
    let timed_out =
        tokio::time::timeout(std::time::Duration::from_millis(50), c.count_notes()).await;
    assert!(timed_out.is_err());
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let next = tokio::time::timeout(std::time::Duration::from_secs(5), c.count_notes())
        .await
        .expect("a poisoned client must fail at once, not wait");
    assert!(matches!(next, Err(Error::Interrupted)), "got {next:?}");
}

#[tokio::test]
async fn text_that_cannot_be_stored_everywhere_is_refused() {
    let mut c = start().await;
    let err = c.insert_task("t1", "a\0b").await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "invalid"),
        "{err:?}"
    );
    assert!(c.is_usable());
    assert!(c.get_task("t1").await.unwrap().is_none());
}

#[tokio::test]
async fn a_note_put_on_a_task_is_listed_with_those_written_under_its_claim() {
    let mut c = start().await;
    c.insert_task("t1", "x").await.unwrap();
    assert!(c.claim_task_leased("t1", "pc/ann", 0, 60).await.unwrap());
    let held = c.get_task("t1").await.unwrap();
    let progress = Note::new("n1", 9, "pc/ann", "handoff", "half done");
    let fenced = c.insert_note_fenced(&progress, "t1", "pc/ann", 1).await;
    assert!(fenced.unwrap());
    let correction = Note::new("n2", 5, "server/lead", "decision", "not the old table");
    for _ in 0..2 {
        c.insert_note_on_task(&correction, "t1").await.unwrap();
    }
    c.insert_note(&Note::new("n3", 1, "pc/ann", "k", "t1"))
        .await
        .unwrap();

    let listed = c.list_notes("t1").await.unwrap();
    let stored = [
        c.get_note("n2").await.unwrap().unwrap(),
        c.get_note("n1").await.unwrap().unwrap(),
    ];
    assert_eq!(listed, stored);
    assert_eq!(listed[0].author, "server/lead");
    assert_eq!(listed[0].body, correction.body);
    assert_eq!(listed[0].task.as_deref(), Some("t1"));
    assert_eq!(c.get_task("t1").await.unwrap(), held);
}

#[tokio::test]
async fn a_note_on_a_task_that_does_not_exist_is_a_refusal() {
    let mut c = start().await;
    let note = Note::new("n1", 5, "server/lead", "decision", "x");
    let err = c.insert_note_on_task(&note, "t9").await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "no_such_task"),
        "{err:?}"
    );
    assert_eq!(err.to_string(), "server: there is no task t9");
    assert!(c.is_usable());
    assert_eq!(c.count_notes().await.unwrap(), 0);
    assert_eq!(c.list_notes("t9").await.unwrap(), []);
}

fn with_brief() -> NewTask {
    let mut task = NewTask::new("t1", "fix the login test", "server/lead");
    task.brief = Some("Run it 50 times.\nThen say \"why\".".into());
    task.repo = Some("web".into());
    task.assignee = Some("pc".into());
    task
}

#[tokio::test]
async fn a_created_task_comes_back_whole_and_a_list_leaves_its_brief_out() {
    let mut c = start().await;
    let task = with_brief();
    let made: Created = c.create_task(&task).await.unwrap();
    assert!(made.created);

    let mut stored = c.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (stored.title.as_str(), stored.state.as_str(), stored.version),
        ("fix the login test", "open", 0)
    );
    assert_eq!(stored.created_by.as_deref(), Some("server/lead"));
    assert_eq!(stored.brief, task.brief);
    assert_eq!(stored.repo, task.repo);
    assert_eq!(stored.assignee, task.assignee);

    stored.brief = None;
    assert_eq!(c.list_tasks(None).await.unwrap(), [stored]);
}

#[tokio::test]
async fn a_task_in_a_repo_that_is_new_beside_others_comes_with_a_hint() {
    let mut c = start().await;
    assert_eq!(c.create_task(&with_brief()).await.unwrap().hint, None);
    let mut other = NewTask::new("t2", "x", "server/lead");
    other.repo = Some("Web".into());
    let made = c.create_task(&other).await.unwrap();
    assert!(made.created);
    let hint = made.hint.unwrap();
    assert!(hint.starts_with("is Web spelled right? "), "{hint}");
    assert!(hint.ends_with(": web"), "{hint}");
}

/// This is what a caller does whose connection broke before the reply.
#[tokio::test]
async fn creating_a_task_again_is_safe_and_another_task_is_a_refusal() {
    let mut c = start().await;
    let task = with_brief();
    assert!(c.create_task(&task).await.unwrap().created);
    c.show_briefs();
    assert!(c.claim_task_leased("t1", "pc/ann", 0, 60).await.unwrap());
    let held = c.get_task("t1").await.unwrap();
    assert!(!c.create_task(&task).await.unwrap().created);

    let mut other = with_brief();
    other.brief = Some("Delete it.".into());
    let err = c.create_task(&other).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "already_exists"),
        "{err:?}"
    );
    assert!(c.is_usable());
    assert_eq!(c.get_task("t1").await.unwrap(), held);
}

#[tokio::test]
async fn a_task_with_a_brief_goes_only_to_a_program_that_shows_briefs() {
    let mut c = start().await;
    c.create_task(&with_brief()).await.unwrap();
    let open = c.get_task("t1").await.unwrap();
    let claim = c.claim_task_leased("t1", "pc/ann", 0, 0).await;
    let takeover = c.reclaim_expired("t1", "pc/bob", 1, 60).await;
    for refused in [claim, takeover] {
        let err = refused.unwrap_err();
        assert!(
            matches!(&err, Error::Refused { code, .. } if code == "brief_not_shown"),
            "{err:?}"
        );
        assert_eq!(
            err.to_string(),
            "server: t1 has a brief that this client cannot show; upgrade harbormaster-mcp"
        );
    }
    assert!(c.is_usable());
    assert_eq!(c.get_task("t1").await.unwrap(), open);

    c.show_briefs();
    assert!(c.claim_task_leased("t1", "pc/ann", 0, 0).await.unwrap());
    assert!(c.reclaim_expired("t1", "pc/bob", 1, 60).await.unwrap());
}

/// Assigning hands no work to anyone, so it needs no `show_briefs`.
#[tokio::test]
async fn a_task_is_assigned_at_the_version_that_was_read_to_a_name_or_to_anyone() {
    let mut c = start().await;
    c.create_task(&with_brief()).await.unwrap();
    let mut expected = c.get_task("t1").await.unwrap().unwrap();
    for (assignee, version) in [(Some("box/w3"), 0), (None, 1)] {
        assert!(c.assign_task("t1", assignee, version).await.unwrap());
        let again = c.assign_task("t1", Some("pc"), version).await;
        assert!(!again.unwrap(), "that version is gone");
        let task = c.get_task("t1").await.unwrap().unwrap();
        expected.assignee = assignee.map(str::to_owned);
        expected.version = version + 1;
        expected.updated_at = task.updated_at;
        assert_eq!(task, expected);
    }

    let err = c.assign_task("t1", Some("p c"), 2).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "invalid"),
        "{err:?}"
    );
    assert!(c.is_usable());
    assert_eq!(c.get_task("t1").await.unwrap(), Some(expected));
}

#[tokio::test]
async fn a_task_waits_for_its_blockers_and_a_claim_says_for_which() {
    let mut c = start().await;
    for id in ["t1", "t2"] {
        c.insert_task(id, "x").await.unwrap();
    }
    let mut task = NewTask::new("t3", "x", "server/lead");
    task.blocked_by = vec!["t2".into(), "t9".into()];
    let err = c.create_task(&task).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "no_such_task"),
        "{err:?}"
    );
    assert!(c.get_task("t3").await.unwrap().is_none());
    task.blocked_by = vec!["t2".into(), "t1".into()];
    assert!(c.create_task(&task).await.unwrap().created);

    assert!(c.claim_task_leased("t1", "ann", 0, 60).await.unwrap());
    assert!(c.finish_task("t1", "ann", 1, "done").await.unwrap());
    let waits = c.get_task("t3").await.unwrap().unwrap();
    let blockers = waits.blocked_by.iter();
    let blockers: Vec<_> = blockers.map(|b| (&*b.id, &*b.state)).collect();
    assert_eq!(blockers, [("t1", "done"), ("t2", "open")]);
    assert_eq!(c.list_tasks(Some("waiting")).await.unwrap(), [waits]);
    let open = c.list_tasks(Some("open")).await.unwrap();
    assert!(open.iter().map(|t| &*t.id).eq(["t2"]), "{open:?}");
    let err = c.claim_task_leased("t3", "ann", 0, 60).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, message }
            if code == "waiting" && message == "t3 is waiting for t2 (open)"),
        "{err:?}"
    );

    assert!(c.remove_blocker("t3", "t2").await.unwrap());
    assert!(!c.remove_blocker("t3", "t2").await.unwrap());
    assert!(c.claim_task_leased("t3", "ann", 0, 60).await.unwrap());
}

#[tokio::test]
async fn a_task_is_cancelled_and_reopened_at_the_version_that_was_read() {
    let mut c = start().await;
    c.insert_task("t1", "x").await.unwrap();
    assert!(!c.reopen_task("t1", 0).await.unwrap(), "open");
    assert!(c.cancel_task("t1", 0).await.unwrap());
    let task = c.get_task("t1").await.unwrap().unwrap();
    assert_eq!((task.state.as_str(), task.version), ("cancelled", 1));
    assert_eq!(c.list_tasks(Some("cancelled")).await.unwrap(), [task]);
    assert!(!c.reopen_task("t1", 0).await.unwrap(), "stale version");
    assert!(c.reopen_task("t1", 1).await.unwrap());
    let task = c.get_task("t1").await.unwrap().unwrap();
    assert_eq!((task.state.as_str(), task.version), ("open", 2));
}

#[tokio::test]
async fn failures_are_reported_read_and_listed() {
    let mut c = start().await;
    for task in ["t1", "t2"] {
        c.insert_task(task, "x").await.unwrap();
    }
    let mut f = Failure::new("f1", "t1", 2, "test", "ann", "broke");
    f.start_commit = "abc".into();
    f.fingerprint = "fp".into();
    f.files = vec![FailureFile::new("src/a.rs", "h1", 12)];
    c.report_failure(&f).await.unwrap();
    c.report_failure(&f).await.unwrap();
    let got = c.get_failure("f1").await.unwrap().unwrap();
    assert!(got.ts > 0, "{got:?}");
    f.ts = got.ts;
    assert_eq!(got, f);
    assert_eq!(c.get_failure("missing").await.unwrap(), None);

    let mut child = Failure::new("f2", "t2", 3, "build", "bob", "again");
    child.parent = Some("f1".into());
    c.report_failure(&child).await.unwrap();
    let all = c.list_failures(&FailureFilter::default()).await.unwrap();
    assert_eq!(all.len(), 2);
    let mut filter = FailureFilter::default();
    filter.task = Some("t1".into());
    assert_eq!(c.list_failures(&filter).await.unwrap(), [f.clone()]);
    filter.limit = Some(0);
    assert_eq!(c.list_failures(&filter).await.unwrap(), []);

    f.summary = "different".into();
    let err = c.report_failure(&f).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "already_exists"),
        "{err:?}"
    );
}

#[tokio::test]
async fn events_and_lessons_round_trip_and_repeats_are_safe() {
    use harbormaster_client::{Failure, FailureEvent, Lesson};
    let mut c = start().await;
    c.insert_task("t1", "x").await.unwrap();
    let f = Failure::new("f1", "t1", 1, "test", "ann", "broke");
    c.report_failure(&f).await.unwrap();

    let event = FailureEvent::new("e1", "f1", 20, "replayed", "ann", "same again");
    c.add_failure_event(&event).await.unwrap();
    c.add_failure_event(&event).await.unwrap();
    let mut other_event = event.clone();
    other_event.result = "different".into();
    let err = c.add_failure_event(&other_event).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, message } if code == "already_exists" && message.contains("result")),
        "{err:?}"
    );

    let mut lesson = Lesson::new("l1", "f1", "web", vec!["src/a.rs".into()], "check it");
    lesson.test = Some("t_login".into());
    c.propose_lesson(&lesson).await.unwrap();
    c.propose_lesson(&lesson).await.unwrap();
    let mut other = lesson.clone();
    other.text = "different".into();
    let err = c.propose_lesson(&other).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, message } if code == "already_exists" && message.contains("text")),
        "{err:?}"
    );
    let mut second = Lesson::new("l2", "f1", "api", vec!["src/a.rs".into()], "other repo");
    second.state = "active".into();
    c.propose_lesson(&second).await.unwrap();
    let mut third = Lesson::new("l3", "f1", "web", vec!["src/b.rs".into()], "other path");
    third.state = "parked".into();
    c.propose_lesson(&third).await.unwrap();
    let mut whole_repo = Lesson::new("l4", "f1", "web", vec![], "whole repo");
    whole_repo.state = "active".into();
    c.propose_lesson(&whole_repo).await.unwrap();

    let mut expected_whole = whole_repo.clone();
    expected_whole.state = "new".into();
    let mut expected_third = third.clone();
    expected_third.state = "new".into();
    let got = c
        .list_lessons("web", &["src/a.rs".to_string()])
        .await
        .unwrap();
    assert_eq!(got, [lesson.clone(), expected_whole.clone()]);
    assert_eq!(got[0].state, "new");
    let got = c
        .list_lessons("web", &["src/b.rs".to_string()])
        .await
        .unwrap();
    assert_eq!(got, [expected_third.clone(), expected_whole.clone()]);
    let got = c.list_lessons("web", &[]).await.unwrap();
    assert_eq!(got, [lesson.clone(), expected_third, expected_whole]);
    let got = c
        .list_lessons("api", &["src/a.rs".to_string()])
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].id, "l2");
    assert_eq!(got[0].state, "new", "a lesson always starts as new");

    let missing = FailureEvent::new("e2", "missing", 1, "solved", "ann", "");
    let err = c.add_failure_event(&missing).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "no_such_failure"),
        "{err:?}"
    );
    let mut bad = Lesson::new("l9", "missing", "web", vec![], "x");
    bad.failure = "missing".into();
    let err = c.propose_lesson(&bad).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "no_such_failure"),
        "{err:?}"
    );
}
