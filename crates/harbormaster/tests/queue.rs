use std::sync::Arc;

use crewlog::{Store, connect};
use harbormaster::WriterQueue;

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
