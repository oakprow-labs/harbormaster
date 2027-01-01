//! The server's own failure records (ADR 0190): a failed finish and a claim that lapsed,
//! each written with the change that caused it and only when that change happened.

use std::sync::Arc;

use crewlog::{Db, Error, Failure, Store};
use tokio::sync::Barrier;

// This test needs only part of it.
#[allow(dead_code)]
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

/// A second failure whose generated id is taken gets the next number.
#[tokio::test]
async fn a_colliding_failure_id_takes_the_next_number() {
    for place in Place::all("failure_collision_number") {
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
        let first = s.list_failures().await.unwrap().remove(0).id;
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
        assert_eq!(failures[0].id, first, "{name}");
        assert_eq!(failures[1].id, format!("{first}-2"), "{name}");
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

/// Worked out from the text of ADR 0190 with another program.
const IDS: [&str; 3] = [
    "task-failure-2aa6dd1746f18a6b5a715aa5c07ef25c",
    "task-failure-b515baa01e666957733a4dbca0a8302f",
    "task-failure-fe044950dc09a89f8cfcc2cbe52231f9",
];

#[tokio::test]
async fn each_failure_of_a_task_is_recorded_with_its_own_claim() {
    for place in Place::all("failure_again") {
        let name = place.name();
        let s = place.store().await;
        s.insert_task("t", "work", 0).await.unwrap();
        claim(&s, "t", "ann", 100, 30).await;
        assert!(s.reclaim_expired("t", "bob", 1, 130, 30).await.unwrap());
        assert!(s.finish_task("t", "bob", 2, 140, "failed").await.unwrap());
        assert!(s.reopen_task("t", 2, 150).await.unwrap());
        assert!(s.claim_task_leased("t", "cat", 3, 160, 30).await.unwrap());
        assert!(s.finish_task("t", "cat", 4, 170, "failed").await.unwrap());
        let mut failures = s.list_failures().await.unwrap();
        failures.sort_by_key(|f| f.claim_version);
        assert_eq!(failures.len(), 3, "{name}: {failures:?}");
        assert_record(&failures[0], "t", 1, "lapsed", "ann", 130);
        assert_record(&failures[1], "t", 2, "failed", "bob", 140);
        assert_record(&failures[2], "t", 4, "failed", "cat", 170);
        // The ids are stored for good, so the way they are made cannot change.
        let ids: Vec<_> = failures.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, IDS, "{name}");
    }
}

async fn change(s: &Db, how: &str, id: &str, owner: &str) -> Result<bool, Error> {
    match how {
        "failed" => s.finish_task(id, owner, 1, 129, "failed").await,
        "reclaimed" => s.reclaim_expired(id, "new", 1, 130, 30).await,
        "assigned" => s.assign_task(id, Some("pc"), 1, 130).await,
        _ => s.cancel_task(id, 1, 130).await,
    }
}

const CHANGES: [&str; 4] = ["failed", "reclaimed", "assigned", "cancelled"];

/// A claim takes any owner, so a name too long for a record must not keep its task.
#[tokio::test]
async fn no_name_of_an_owner_keeps_a_task_from_being_failed_or_freed() {
    let owners = [
        (String::new(), String::new()),
        ("\u{1b}[2J\r\n ".into(), "\u{1b}[2J\r\n ".into()),
        ("x".repeat(200), "x".repeat(200)),
        ("x".repeat(201), "x".repeat(200)),
        // Two bytes each, so byte 200 is in the middle of one.
        (
            format!("x{}", "é".repeat(5000)),
            format!("x{}", "é".repeat(99)),
        ),
    ];
    for place in Place::all("failure_owners") {
        let name = place.name();
        let s = place.store().await;
        for (n, (owner, author)) in owners.iter().enumerate() {
            for how in CHANGES {
                let id = format!("{how}-{n}");
                s.insert_task(&id, "work", 0).await.unwrap();
                claim(&s, &id, owner, 100, 30).await;
                let changed = change(&s, how, &id, owner).await;
                assert!(matches!(changed, Ok(true)), "{name} {id}: {changed:?}");
                let failures = s.list_failures().await.unwrap();
                let got = for_task(&failures, &id);
                assert_eq!(got.len(), 1, "{name} {id}: {got:?}");
                let (kind, ts) = match how {
                    "failed" => ("failed", 129),
                    _ => ("lapsed", 130),
                };
                assert_record(got[0], &id, 1, kind, author, ts);
            }
        }
        let board = s.snapshot().await.unwrap();
        let copy = Place::all("failure_owners_copy")
            .swap_remove(0)
            .store()
            .await;
        copy.restore(&board, 200).await.unwrap();
        assert_eq!(
            copy.list_failures().await.unwrap(),
            board.failures,
            "{name}"
        );
    }
}

/// Versions before the limit on ids stored longer ones. A failure cannot name such a task.
#[tokio::test]
async fn odd_ids_are_recorded_and_one_too_long_for_a_record_still_ends() {
    for place in Place::all("failure_ids") {
        let name = place.name();
        let s = place.store().await;
        for id in ["", " ", "it's\r\n\u{202e}", &"é".repeat(512)] {
            s.insert_task(id, "work", 0).await.unwrap();
            claim(&s, id, "ann", 100, 30).await;
            assert!(change(&s, "failed", id, "ann").await.unwrap(), "{name}");
            let failures = s.list_failures().await.unwrap();
            let got = for_task(&failures, id);
            assert_eq!(got.len(), 1, "{name} {id:?}: {got:?}");
            assert_record(got[0], id, 1, "failed", "ann", 129);
        }
        let before = s.list_failures().await.unwrap();
        for (how, letter) in CHANGES.iter().zip(["a", "b", "c", "d"]) {
            let id = letter.repeat(1025);
            let row = format!(
                "INSERT INTO tasks (id, title, state, owner, version, lease_until)
                 VALUES ('{id}', 'work', 'claimed', 'ann', 1, 130)"
            );
            place.sql(&[row]).await;
            let changed = change(&s, how, &id, "ann").await;
            assert!(matches!(changed, Ok(true)), "{name} {how}: {changed:?}");
        }
        assert_eq!(s.list_failures().await.unwrap(), before, "{name}");
    }
}

#[tokio::test]
async fn without_its_record_the_task_does_not_change() {
    for place in Place::all("failure_together") {
        let name = place.name();
        let s = place.store().await;
        for how in CHANGES {
            s.insert_task(how, "work", 0).await.unwrap();
            claim(&s, how, "ann", 100, 30).await;
        }
        let before = s.list_tasks(None).await.unwrap();
        place
            .sql(&["ALTER TABLE failures RENAME TO gone".into()])
            .await;
        for how in CHANGES {
            let changed = change(&s, how, how, "ann").await;
            assert!(
                matches!(changed, Err(Error::Backend(_))),
                "{name} {how}: {changed:?}"
            );
        }
        assert_eq!(s.list_tasks(None).await.unwrap(), before, "{name}");
        // What records nothing needs no such table.
        s.insert_task("done", "work", 0).await.unwrap();
        claim(&s, "done", "ann", 100, 30).await;
        assert!(
            s.finish_task("done", "ann", 1, 120, "done").await.unwrap(),
            "{name}"
        );
    }
}

/// Every pair of the four changes at once, from two stores on threads of their own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_two_changes_at_once_one_wins_and_only_it_is_recorded() {
    async fn until_not_busy(s: &Db, how: &str, id: &str) -> bool {
        loop {
            match change(s, how, id, "ann").await {
                Err(Error::Busy { .. }) => {}
                other => return other.unwrap(),
            }
        }
    }
    for place in Place::all("failure_pairs") {
        let name = place.name();
        let stores = [Arc::new(place.store().await), Arc::new(place.store().await)];
        for (n, first) in CHANGES.iter().enumerate() {
            for second in &CHANGES[n..] {
                for round in 0..5 {
                    let id = format!("{first} {second} {round}");
                    stores[0].insert_task(&id, "work", 0).await.unwrap();
                    claim(&*stores[0], &id, "ann", 100, 30).await;
                    let start = Arc::new(Barrier::new(2));
                    let [a, b] = [(0, *first), (1, *second)].map(|(n, how)| {
                        let (s, start) = (Arc::clone(&stores[n]), Arc::clone(&start));
                        let id = id.clone();
                        tokio::spawn(async move {
                            start.wait().await;
                            until_not_busy(&s, how, &id).await
                        })
                    });
                    let won = [a.await.unwrap(), b.await.unwrap()];
                    assert!(won[0] != won[1], "{name} {id}: {won:?}");
                    let winner = if won[0] { *first } else { *second };
                    let failures = stores[0].list_failures().await.unwrap();
                    let got = for_task(&failures, &id);
                    assert_eq!(got.len(), 1, "{name} {id}: {got:?}");
                    let (kind, ts) = match winner {
                        "failed" => ("failed", 129),
                        _ => ("lapsed", 130),
                    };
                    assert_record(got[0], &id, 1, kind, "ann", ts);
                }
            }
        }
    }
}

/// A claim stored without a lease, as old claims are, can still be failed by its owner.
#[tokio::test]
async fn an_old_claim_without_a_lease_can_fail_on_every_database() {
    for place in Place::all("failure_no_lease") {
        let s = place.store().await;
        place
            .sql(&[
                "INSERT INTO tasks (id, title, state, owner, version, lease_until)
                 VALUES ('old', 'x', 'claimed', 'ann', 1, NULL)"
                    .into(),
            ])
            .await;
        let failed = s.finish_task("old", "ann", 1, 100, "failed").await;
        assert!(failed.unwrap(), "{}", place.name());
        let t = s.get_task("old").await.unwrap().unwrap();
        assert_eq!(
            (t.state.as_str(), t.owner.as_deref(), t.lease_until),
            ("failed", Some("ann"), None),
            "{}",
            place.name()
        );
    }
}
