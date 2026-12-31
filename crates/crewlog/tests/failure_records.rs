//! The server's own failure records (ADR 0166): a failed finish and a claim that lapsed,
//! each written with the change that caused it and only when that change happened.

use std::sync::Arc;

use crewlog::{Error, Failure, Store};
use tokio::sync::Barrier;

mod place;

use place::Place;

fn for_task<'a>(failures: &'a [Failure], task: &str) -> Vec<&'a Failure> {
    failures.iter().filter(|f| f.task == task).collect()
}

fn assert_record(f: &Failure, task: &str, claim_version: i64, kind: &str, author: &str, ts: i64) {
    assert!(!f.id.is_empty() && f.id.len() <= 1024, "{f:?}");
    assert_eq!(f.task, task, "{f:?}");
    assert_eq!(f.claim_version, claim_version, "{f:?}");
    assert_eq!(f.kind, kind, "{f:?}");
    assert_eq!(f.author, author, "{f:?}");
    assert_eq!(f.ts, ts, "{f:?}");
    assert!(f.start_commit.is_empty(), "{f:?}");
    assert!(f.fingerprint.is_empty(), "{f:?}");
    assert!(!f.summary.trim().is_empty(), "{f:?}");
    assert!(f.files.is_empty(), "{f:?}");
    assert_eq!(f.parent, None, "{f:?}");
}

async fn claim(s: &impl Store, id: &str, owner: &str, now: i64, ttl: i64) -> i64 {
    assert!(
        s.claim_task_leased(id, owner, 0, now, ttl).await.unwrap(),
        "{id}"
    );
    s.get_task(id).await.unwrap().unwrap().version
}

#[tokio::test]
async fn a_failed_finish_records_one_failure_and_done_or_release_records_none() {
    for place in Place::all("failure_finish") {
        let name = place.name();
        let s = place.store().await;
        for id in ["failed", "done", "released", "expired"] {
            s.insert_task(id, "work", 0).await.unwrap();
        }
        let failed_version = claim(&s, "failed", "ann", 100, 30).await;
        let done_version = claim(&s, "done", "ann", 100, 30).await;
        let release_version = claim(&s, "released", "ann", 100, 30).await;
        let expired_version = claim(&s, "expired", "ann", 100, 30).await;

        assert!(
            s.finish_task("failed", "ann", failed_version, 120, "failed")
                .await
                .unwrap(),
            "{name}"
        );
        assert!(
            s.finish_task("done", "ann", done_version, 120, "done")
                .await
                .unwrap(),
            "{name}"
        );
        assert!(
            s.release_task("released", "ann", release_version, 120)
                .await
                .unwrap(),
            "{name}"
        );
        // Its lease ended at 130.
        assert!(
            !s.finish_task("expired", "ann", expired_version, 130, "failed")
                .await
                .unwrap(),
            "{name}"
        );
        assert!(
            !s.release_task("expired", "ann", expired_version, 130)
                .await
                .unwrap(),
            "{name}"
        );

        let failures = s.list_failures().await.unwrap();
        assert_eq!(failures.len(), 1, "{name}: {failures:?}");
        assert_record(&failures[0], "failed", failed_version, "failed", "ann", 120);

        // Saying it again changes nothing, and writes no second record.
        assert!(
            !s.finish_task("failed", "ann", failed_version, 121, "failed")
                .await
                .unwrap(),
            "{name}"
        );
        assert_eq!(s.list_failures().await.unwrap(), failures, "{name}");
    }
}

#[tokio::test]
async fn a_lapsed_claim_records_one_failure_when_reclaimed_assigned_or_cancelled() {
    for place in Place::all("failure_lapsed") {
        let name = place.name();
        let s = place.store().await;
        for id in [
            "reclaimed",
            "assigned",
            "cancelled",
            "live",
            "open",
            "released",
            "expired",
        ] {
            s.insert_task(id, "work", 0).await.unwrap();
        }
        let reclaimed = claim(&s, "reclaimed", "old", 100, 30).await;
        let assigned = claim(&s, "assigned", "old", 100, 30).await;
        let cancelled = claim(&s, "cancelled", "old", 100, 30).await;
        let live = claim(&s, "live", "old", 100, 30).await;
        let released = claim(&s, "released", "old", 100, 30).await;
        let expired = claim(&s, "expired", "old", 100, 30).await;

        assert!(
            s.reclaim_expired("reclaimed", "new", reclaimed, 130, 30)
                .await
                .unwrap(),
            "{name}"
        );
        assert!(
            s.assign_task("assigned", Some("pc"), assigned, 130)
                .await
                .unwrap(),
            "{name}"
        );
        assert!(
            s.cancel_task("cancelled", cancelled, 130).await.unwrap(),
            "{name}"
        );
        // A live claim is not taken over, an open task has no claim to lapse, and a
        // release is not a failure.
        assert!(
            !s.assign_task("live", Some("pc"), live, 129).await.unwrap(),
            "{name}"
        );
        assert!(!s.cancel_task("live", live, 129).await.unwrap(), "{name}");
        assert!(
            !s.reclaim_expired("live", "new", live, 129, 30)
                .await
                .unwrap(),
            "{name}"
        );
        assert!(
            s.assign_task("open", Some("pc"), 0, 130).await.unwrap(),
            "{name}"
        );
        assert!(s.cancel_task("open", 1, 130).await.unwrap(), "{name}");
        assert!(
            s.release_task("released", "old", released, 120)
                .await
                .unwrap(),
            "{name}"
        );
        assert!(
            !s.release_task("expired", "old", expired, 130)
                .await
                .unwrap(),
            "{name}"
        );

        let failures = s.list_failures().await.unwrap();
        assert_eq!(failures.len(), 3, "{name}: {failures:?}");
        for (task, version) in [
            ("reclaimed", reclaimed),
            ("assigned", assigned),
            ("cancelled", cancelled),
        ] {
            let got = for_task(&failures, task);
            assert_eq!(got.len(), 1, "{name} {task}: {failures:?}");
            assert_record(got[0], task, version, "lapsed", "old", 130);
        }

        // A takeover at the wrong version changes nothing and writes no record.
        assert!(
            !s.reclaim_expired("reclaimed", "new", reclaimed, 200, 30)
                .await
                .unwrap(),
            "{name}"
        );
        assert!(
            !s.assign_task("assigned", Some("pc"), assigned, 200)
                .await
                .unwrap(),
            "{name}"
        );
        assert!(
            !s.cancel_task("cancelled", cancelled, 200).await.unwrap(),
            "{name}"
        );
        assert_eq!(s.list_failures().await.unwrap(), failures, "{name}");
    }
}

#[tokio::test]
async fn a_task_made_again_after_its_row_was_deleted_gets_a_second_failure() {
    for place in Place::all("failure_recreated") {
        let name = place.name();
        let s = place.store().await;
        s.insert_task("t", "work", 0).await.unwrap();
        let version = claim(&s, "t", "ann", 100, 30).await;
        assert!(
            s.finish_task("t", "ann", version, 120, "failed")
                .await
                .unwrap(),
            "{name}"
        );
        place
            .sql(&["DELETE FROM tasks WHERE id = 't'".into()])
            .await;
        s.insert_task("t", "work", 0).await.unwrap();
        let version = claim(&s, "t", "bob", 200, 30).await;
        assert!(
            s.finish_task("t", "bob", version, 220, "failed")
                .await
                .unwrap(),
            "{name}"
        );
        let failures = s.list_failures().await.unwrap();
        assert_eq!(failures.len(), 2, "{name}: {failures:?}");
        assert_ne!(failures[0].id, failures[1].id, "{name}: {failures:?}");
        assert_record(&failures[0], "t", 1, "failed", "ann", 120);
        assert_record(&failures[1], "t", 1, "failed", "bob", 220);
    }
}

async fn finish_failed<S: Store>(s: &S, id: &str, owner: &str, version: i64, now: i64) -> bool {
    loop {
        match s.finish_task(id, owner, version, now, "failed").await {
            Err(Error::Busy { .. }) => continue,
            other => return other.unwrap(),
        }
    }
}

async fn reclaim<S: Store>(s: &S, id: &str, owner: &str, version: i64, now: i64) -> bool {
    loop {
        match s.reclaim_expired(id, owner, version, now, 30).await {
            Err(Error::Busy { .. }) => continue,
            other => return other.unwrap(),
        }
    }
}

async fn assign<S: Store>(s: &S, id: &str, version: i64, now: i64) -> bool {
    loop {
        match s.assign_task(id, Some("pc"), version, now).await {
            Err(Error::Busy { .. }) => continue,
            other => return other.unwrap(),
        }
    }
}

async fn cancel<S: Store>(s: &S, id: &str, version: i64, now: i64) -> bool {
    loop {
        match s.cancel_task(id, version, now).await {
            Err(Error::Busy { .. }) => continue,
            other => return other.unwrap(),
        }
    }
}

#[tokio::test]
async fn two_clients_racing_write_one_failure() {
    for place in Place::all("failure_race") {
        let name = place.name();
        let a = place.store().await;
        let b = place.store().await;
        for id in ["finish", "reclaim", "assign", "boundary"] {
            a.insert_task(id, "work", 0).await.unwrap();
        }
        claim(&a, "finish", "ann", 100, 30).await;
        claim(&a, "reclaim", "ann", 100, 30).await;
        claim(&a, "assign", "ann", 100, 30).await;
        claim(&a, "boundary", "ann", 100, 30).await;

        // Two identical failed finishes: one changes the task, the other sees it ended.
        let barrier = Arc::new(Barrier::new(2));
        let (ra, rb) = tokio::join!(
            async {
                barrier.wait().await;
                finish_failed(&a, "finish", "ann", 1, 120).await
            },
            async {
                barrier.wait().await;
                finish_failed(&b, "finish", "ann", 1, 120).await
            },
        );
        assert_eq!(
            [ra, rb].iter().filter(|w| **w).count(),
            1,
            "{name}: {ra} {rb}"
        );
        let failures = a.list_failures().await.unwrap();
        let got = for_task(&failures, "finish");
        assert_eq!(got.len(), 1, "{name}: {failures:?}");
        assert_record(got[0], "finish", 1, "failed", "ann", 120);

        // Two clients reclaim the same expired claim.
        let barrier = Arc::new(Barrier::new(2));
        let (ra, rb) = tokio::join!(
            async {
                barrier.wait().await;
                reclaim(&a, "reclaim", "bob", 1, 130).await
            },
            async {
                barrier.wait().await;
                reclaim(&b, "reclaim", "carol", 1, 130).await
            },
        );
        assert_eq!(
            [ra, rb].iter().filter(|w| **w).count(),
            1,
            "{name}: {ra} {rb}"
        );
        let failures = a.list_failures().await.unwrap();
        let got = for_task(&failures, "reclaim");
        assert_eq!(got.len(), 1, "{name}: {failures:?}");
        assert_record(got[0], "reclaim", 1, "lapsed", "ann", 130);

        // A client assigns and another cancels the same ended claim.
        let barrier = Arc::new(Barrier::new(2));
        let (ra, rb) = tokio::join!(
            async {
                barrier.wait().await;
                assign(&a, "assign", 1, 130).await
            },
            async {
                barrier.wait().await;
                cancel(&b, "assign", 1, 130).await
            },
        );
        assert_eq!(
            [ra, rb].iter().filter(|w| **w).count(),
            1,
            "{name}: {ra} {rb}"
        );
        let failures = a.list_failures().await.unwrap();
        let got = for_task(&failures, "assign");
        assert_eq!(got.len(), 1, "{name}: {failures:?}");
        assert_record(got[0], "assign", 1, "lapsed", "ann", 130);

        // A failed finish at the last live second and a takeover at the first ended one.
        let barrier = Arc::new(Barrier::new(2));
        let (finished, reclaimed) = tokio::join!(
            async {
                barrier.wait().await;
                finish_failed(&a, "boundary", "ann", 1, 129).await
            },
            async {
                barrier.wait().await;
                reclaim(&b, "boundary", "bob", 1, 130).await
            },
        );
        assert_eq!(
            [finished, reclaimed].iter().filter(|w| **w).count(),
            1,
            "{name}: {finished} {reclaimed}"
        );
        let failures = a.list_failures().await.unwrap();
        let got = for_task(&failures, "boundary");
        assert_eq!(got.len(), 1, "{name}: {failures:?}");
        if finished {
            assert_record(got[0], "boundary", 1, "failed", "ann", 129);
        } else {
            assert_record(got[0], "boundary", 1, "lapsed", "ann", 130);
        }
    }
}
