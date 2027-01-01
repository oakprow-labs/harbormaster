use std::sync::Arc;

use crewlog::{Error, NewTask, Note, Store, connect};
use harbormaster::WriterQueue;

/// `turso`, and the Postgres server of `HARBORMASTER_TEST_PG_URL` if one is set.
fn urls(turso: String) -> Vec<String> {
    let pg = std::env::var("HARBORMASTER_TEST_PG_URL").ok();
    assert!(
        pg.is_some() || std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
        "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
    );
    std::iter::once(turso).chain(pg).collect()
}

async fn queue() -> WriterQueue {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    WriterQueue::new(Arc::new(db))
}

#[tokio::test]
async fn many_concurrent_claims_have_one_winner() {
    let q = queue().await;
    q.insert_task("t1", "race", 0).await.unwrap();
    let mut handles = Vec::new();
    for i in 0..20 {
        let q = q.clone();
        handles.push(tokio::spawn(async move {
            q.claim_task_leased("t1", &format!("w{i}"), 0, 0, 30)
                .await
                .unwrap()
        }));
    }
    let mut winners = 0;
    for h in handles {
        winners += usize::from(h.await.unwrap());
    }
    assert_eq!(winners, 1);
}

#[tokio::test]
async fn writes_apply_in_submission_order() {
    let q = queue().await;
    q.insert_task("t1", "first title", 7).await.unwrap();
    q.insert_task("t1", "second title", 0).await.unwrap_err();
    let note = crewlog::Note::new("n1", 1, "a", "k", "kept");
    q.insert_note(&note, 8).await.unwrap();
    q.insert_note(&crewlog::Note::new("n1", 2, "b", "k", "ignored"), 0)
        .await
        .unwrap();
    let n = q.store().get_note("n1").await.unwrap().unwrap();
    assert_eq!((n.body.as_str(), n.received_at), ("kept", Some(8)));
    let t = q.store().get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.title.as_str(), t.created_at), ("first title", Some(7)));
}

#[tokio::test]
async fn a_failed_write_does_not_stop_the_queue() {
    let q = queue().await;
    q.insert_task("t1", "a", 0).await.unwrap();
    assert!(q.insert_task("t1", "dup", 0).await.is_err());
    q.insert_task("t2", "b", 0).await.unwrap();
    assert!(q.store().get_task("t2").await.unwrap().is_some());
}

#[tokio::test]
async fn of_many_callers_that_create_one_task_one_makes_it() {
    let q = queue().await;
    let mut handles = Vec::new();
    for at in 0..20 {
        let q = q.clone();
        handles.push(tokio::spawn(async move {
            let task = NewTask::new("t1", "race", "lead");
            (at, q.create_task(&task, at).await.unwrap().created)
        }));
    }
    let mut makers = Vec::new();
    for h in handles {
        let (at, created) = h.await.unwrap();
        if created {
            makers.push(Some(at));
        }
    }
    let t = q.store().get_task("t1").await.unwrap().unwrap();
    assert_eq!(makers, [t.created_at]);
}

#[tokio::test]
async fn a_refused_create_does_not_stop_the_queue() {
    let q = queue().await;
    let lead = NewTask::new("t1", "x", "lead");
    assert!(q.create_task(&lead, 0).await.unwrap().created);
    let other = NewTask::new("t1", "x", "someone");
    let err = q.create_task(&other, 0).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "already_exists"),
        "{err:?}"
    );
    assert!(!q.create_task(&lead, 0).await.unwrap().created);
}

#[tokio::test]
async fn a_refused_note_on_a_task_does_not_stop_the_queue() {
    let q = queue().await;
    let note = Note::new("n1", 1, "lead", "k", "x");
    let err = q.insert_note_on_task(&note, "t1", 5).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "no_such_task"),
        "{err:?}"
    );
    q.insert_task("t1", "x", 6).await.unwrap();
    q.insert_note_on_task(&note, "t1", 7).await.unwrap();
    let listed = q.store().list_notes("t1").await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].received_at, Some(7));
}

#[tokio::test]
async fn a_refused_claim_or_assignment_does_not_stop_the_queue() {
    let q = queue().await;
    let mut new = NewTask::new("t1", "x", "lead");
    new.assignee = Some("pc".into());
    q.create_task(&new, 0).await.unwrap();
    for (refused, word) in [
        (
            q.claim_task_leased("t1", "box/w3", 0, 5, 30).await,
            "not_for_you",
        ),
        (q.assign_task("t1", Some("a b"), 0, 6).await, "invalid"),
    ] {
        let err = refused.unwrap_err();
        assert!(
            matches!(&err, Error::Refused { code, .. } if code == word),
            "{err:?}"
        );
    }
    assert!(q.assign_task("t1", Some("box"), 0, 7).await.unwrap());
    assert!(!q.assign_task("t1", None, 0, 8).await.unwrap());
    let t = q.store().get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.assignee.as_deref(), t.version), (Some("box"), 1));
    assert_eq!(t.updated_at, Some(7));
    let claim = q.claim_task_leased("t1", "box/w3", 1, 9, 30).await;
    assert!(claim.unwrap());
}

#[tokio::test]
async fn a_limit_applies_to_the_next_claim_in_the_queue() {
    let q = queue().await;
    for id in ["t1", "t2"] {
        let mut new = NewTask::new(id, "x", "lead");
        new.repo = Some("web".into());
        q.create_task(&new, 0).await.unwrap();
    }
    let err = q.set_repo_limit("web", Some(-1)).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "invalid"),
        "{err:?}"
    );
    let (limited, first, second) = tokio::join!(
        q.set_repo_limit("web", Some(1)),
        q.claim_task_leased("t1", "ann", 0, 5, 30),
        q.claim_task_leased("t2", "bob", 0, 5, 30),
    );
    limited.unwrap();
    assert!(first.unwrap());
    let err = second.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "repo_full"),
        "{err:?}"
    );
    q.set_repo_limit("web", None).await.unwrap();
    let claim = q.claim_task_leased("t2", "bob", 0, 6, 30).await;
    assert!(claim.unwrap());
}

#[tokio::test]
async fn a_link_that_is_taken_away_does_not_hold_up_the_next_claim_in_the_queue() {
    let q = queue().await;
    q.insert_task("a", "x", 0).await.unwrap();
    let mut new = NewTask::new("t", "x", "lead");
    new.blocked_by = vec!["gone".into()];
    let err = q.create_task(&new, 1).await.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "no_such_task"),
        "{err:?}"
    );
    new.blocked_by = vec!["a".into()];
    let (made, early, removed, claimed) = tokio::join!(
        q.create_task(&new, 1),
        q.claim_task_leased("t", "ann", 0, 5, 30),
        q.remove_blocker("t", "a"),
        q.claim_task_leased("t", "ann", 0, 5, 30),
    );
    assert!(made.unwrap().created);
    let err = early.unwrap_err();
    assert!(
        matches!(&err, Error::Refused { code, .. } if code == "waiting"),
        "{err:?}"
    );
    assert!(removed.unwrap() && claimed.unwrap());
}

#[tokio::test]
async fn a_cancellation_is_a_write_of_the_queue() {
    let q = queue().await;
    q.insert_task("t1", "x", 0).await.unwrap();
    assert!(q.cancel_task("t1", 0, 7).await.unwrap());
    assert!(!q.cancel_task("t1", 1, 8).await.unwrap());
    let t = q.store().get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.state.as_str(), t.version), ("cancelled", 1));
    assert_eq!(t.updated_at, Some(7));
}

#[tokio::test]
async fn a_reopen_is_a_write_of_the_queue() {
    let q = queue().await;
    q.insert_task("t1", "x", 0).await.unwrap();
    assert!(q.cancel_task("t1", 0, 7).await.unwrap());
    assert!(q.reopen_task("t1", 1, 8).await.unwrap());
    assert!(!q.reopen_task("t1", 2, 9).await.unwrap());
    let t = q.store().get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.state.as_str(), t.version), ("open", 2));
    assert_eq!(t.updated_at, Some(8));
}

#[tokio::test]
async fn a_claim_whose_caller_stops_waiting_in_the_queue_is_not_made() {
    for url in urls("turso://:memory:".to_owned()) {
        let db = connect(&url).await.unwrap();
        db.migrate().await.unwrap();
        let q = WriterQueue::new(Arc::new(db));
        let id = format!("dropped-claim-{}", std::process::id());
        q.insert_task(&id, "x", 0).await.unwrap();
        // The first poll sends the claim, and the writer has not run when it is dropped.
        tokio::select! {
            biased;
            _ = q.claim_task_leased(&id, "ann", 0, 5, 30) => panic!("answered at once"),
            () = std::future::ready(()) => {}
        }
        assert!(q.claim_task_leased(&id, "bob", 0, 5, 30).await.unwrap());
    }
}

#[tokio::test]
async fn a_claim_that_has_begun_runs_to_its_end_when_its_caller_stops_waiting() {
    // A plain file, where the write is still under way after the writer's first turn.
    let pid = std::process::id();
    let file = std::env::temp_dir().join(format!("harbormaster-begun-claim-{pid}"));
    for url in urls(format!("turso://{}", file.display())) {
        let db = connect(&url).await.unwrap();
        db.migrate().await.unwrap();
        let q = WriterQueue::new(Arc::new(db));
        let id = format!("begun-claim-{pid}");
        q.insert_task(&id, "x", 0).await.unwrap();
        let mut claim = Box::pin(q.claim_task_leased(&id, "ann", 0, 5, 30));
        tokio::select! {
            biased;
            _ = &mut claim => panic!("answered at once"),
            () = std::future::ready(()) => {}
        }
        // The writer takes the claim and begins it.
        tokio::task::yield_now().await;
        drop(claim);
        assert!(!q.claim_task_leased(&id, "bob", 0, 5, 30).await.unwrap());
    }
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", file.display()));
    }
}

/// Makes a change of task `t` in a runtime of its own, which ends as soon as the change is
/// answered, and with it the writer. Then reads the task from the file. The runtime looks
/// after each turn of the writer whether there is an answer.
fn stopped_once_answered(
    url: &str,
    change: impl AsyncFnOnce(&WriterQueue) -> Result<bool, Error>,
) -> (String, i64, Option<i64>) {
    let runtime = || {
        let mut builder = tokio::runtime::Builder::new_current_thread();
        builder.enable_all().event_interval(1).build().unwrap()
    };
    let answer = runtime()
        .block_on(async { change(&WriterQueue::new(Arc::new(connect(url).await.unwrap()))).await });
    assert!(answer.unwrap());
    let read = async { connect(url).await.unwrap().get_task("t").await };
    let t = runtime().block_on(read).unwrap().unwrap();
    (t.state, t.version, t.lease_until)
}

#[test]
fn an_answered_change_of_a_claim_is_stored_when_the_writer_stops() {
    let file = std::env::temp_dir().join(format!("harbormaster-answered-{}", std::process::id()));
    let url = format!("turso://{}", file.display());
    let made = stopped_once_answered(&url, async |q| {
        q.store().migrate().await?;
        let task = NewTask::new("t", "x", "lead");
        Ok(q.create_task(&task, 0).await?.created)
    });
    assert_eq!(made, ("open".into(), 0, None));
    let claimed = stopped_once_answered(&url, async |q| {
        q.claim_task_leased("t", "ann", 0, 5, 30).await
    });
    assert_eq!(claimed, ("claimed".into(), 1, Some(35)));
    let renewed = stopped_once_answered(&url, async |q| q.renew_lease("t", "ann", 1, 6, 60).await);
    assert_eq!(renewed, ("claimed".into(), 1, Some(66)));
    let taken_over = stopped_once_answered(&url, async |q| {
        q.reclaim_expired("t", "bob", 1, 66, 30).await
    });
    assert_eq!(taken_over, ("claimed".into(), 2, Some(96)));
    let released = stopped_once_answered(&url, async |q| q.release_task("t", "bob", 2, 70).await);
    assert_eq!(released, ("open".into(), 3, None));
    let finished = stopped_once_answered(&url, async |q| {
        q.claim_task_leased("t", "ann", 3, 71, 30).await?;
        q.finish_task("t", "ann", 4, 72, "done").await
    });
    assert_eq!(finished, ("done".into(), 4, None));
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", file.display()));
    }
}
