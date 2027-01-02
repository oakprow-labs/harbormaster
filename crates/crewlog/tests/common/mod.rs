use crewlog::{
    DEFAULT_LEASE_SECS, Error, MAX_LEASE_SECS, NewTask, Note, NoteFilter, NoteSummary, Snapshot,
    Store, Task,
};

pub fn note(id: &str, ts: i64, body: &str) -> Note {
    Note::new(id, ts, "tester", "observation", body)
}

pub async fn migrate_twice_is_harmless<S: Store>(s: &S) {
    s.migrate().await.unwrap();
    s.migrate().await.unwrap();
}

pub async fn duplicate_note_insert_keeps_one<S: Store>(s: &S) {
    s.insert_note(&note("n1", 10, "hello"), 0).await.unwrap();
    s.insert_note(&note("n1", 99, "changed"), 0).await.unwrap();
    assert_eq!(s.count_notes().await.unwrap(), 1);
    assert_eq!(s.get_note("n1").await.unwrap().unwrap().body, "hello");
}

pub async fn get_note_round_trips<S: Store>(s: &S) {
    let n = Note::new("n1", 1_700_000_000, "ann", "decision", "use plain WAL");
    s.insert_note(&n, 1_700_000_003).await.unwrap();
    let mut stored = n;
    stored.received_at = Some(1_700_000_003);
    assert_eq!(s.get_note("n1").await.unwrap(), Some(stored));
    assert_eq!(s.get_note("missing").await.unwrap(), None);
    assert_eq!(s.count_notes().await.unwrap(), 1);
}

pub async fn search_finds_keyword_oldest_first<S: Store>(s: &S) {
    s.insert_note(&note("b", 20, "deploy web"), 0)
        .await
        .unwrap();
    s.insert_note(&note("a", 10, "deploy api"), 0)
        .await
        .unwrap();
    s.insert_note(&note("c", 30, "fix docs"), 0).await.unwrap();
    let ids: Vec<_> = s
        .search_notes("deploy")
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.id)
        .collect();
    assert_eq!(ids, ["a", "b"]);
    assert!(s.search_notes("zzz").await.unwrap().is_empty());
}

pub async fn new_task_is_open_and_unowned<S: Store>(s: &S) {
    s.insert_task("t1", "write spec", 0).await.unwrap();
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (t.title.as_str(), t.state.as_str(), t.owner, t.version),
        ("write spec", "open", None, 0)
    );
    assert_eq!(s.get_task("missing").await.unwrap(), None);
}

pub async fn claim_follows_the_version<S: Store>(s: &S) {
    s.insert_task("t1", "write spec", 0).await.unwrap();
    assert!(s.claim_task_leased("t1", "w1", 0, 0, 30).await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (t.state.as_str(), t.owner.as_deref(), t.version),
        ("claimed", Some("w1"), 1)
    );
    assert!(!s.claim_task_leased("t1", "w2", 0, 0, 30).await.unwrap());
    assert_eq!(
        s.get_task("t1").await.unwrap().unwrap().owner.as_deref(),
        Some("w1")
    );
}

pub async fn claim_of_unknown_task_is_false<S: Store>(s: &S) {
    assert!(!s.claim_task_leased("nope", "w", 0, 0, 30).await.unwrap());
}

pub async fn concurrent_claims_have_one_winner<S: Store>(s: &S) {
    s.insert_task("t1", "race", 0).await.unwrap();
    let (a, b) = tokio::join!(
        s.claim_task_leased("t1", "w1", 0, 0, 30),
        s.claim_task_leased("t1", "w2", 0, 0, 30)
    );
    assert_eq!([a.unwrap(), b.unwrap()].iter().filter(|w| **w).count(), 1);
}

fn bodies(found: Vec<Note>) -> Vec<String> {
    found.into_iter().map(|n| n.body).collect()
}

pub async fn keyword_search_is_literal<S: Store>(s: &S) {
    s.insert_note(&note("a", 1, "100% done"), 0).await.unwrap();
    s.insert_note(&note("b", 2, "100 items"), 0).await.unwrap();
    s.insert_note(&note("c", 3, "a_c and a\\c"), 0)
        .await
        .unwrap();
    s.insert_note(&note("d", 4, "abc"), 0).await.unwrap();
    assert_eq!(bodies(s.search_notes("100%").await.unwrap()), ["100% done"]);
    assert_eq!(
        bodies(s.search_notes("a_c").await.unwrap()),
        ["a_c and a\\c"]
    );
    assert_eq!(
        bodies(s.search_notes("a\\c").await.unwrap()),
        ["a_c and a\\c"]
    );
    assert_eq!(s.search_notes("%").await.unwrap().len(), 1);
    assert_eq!(s.search_notes("_").await.unwrap().len(), 1);
}

pub async fn keyword_search_ignores_case<S: Store>(s: &S) {
    s.insert_note(&note("a", 1, "Deploy API"), 0).await.unwrap();
    assert_eq!(s.search_notes("deploy").await.unwrap().len(), 1);
    assert_eq!(s.search_notes("DEPLOY api").await.unwrap().len(), 1);
}

pub async fn pattern_search_uses_like_wildcards<S: Store>(s: &S) {
    s.insert_note(&note("a", 1, "deploy api"), 0).await.unwrap();
    s.insert_note(&note("b", 2, "deploy web"), 0).await.unwrap();
    s.insert_note(&note("c", 3, "fix deploy"), 0).await.unwrap();
    s.insert_note(&note("d", 4, "50% off"), 0).await.unwrap();
    let prefix = bodies(s.search_notes_pattern("deploy%").await.unwrap());
    assert_eq!(prefix, ["deploy api", "deploy web"]);
    let one_char = bodies(s.search_notes_pattern("deploy ap_").await.unwrap());
    assert_eq!(one_char, ["deploy api"]);
    assert_eq!(s.search_notes_pattern("%deploy").await.unwrap().len(), 1);
    assert!(s.search_notes_pattern("deploy").await.unwrap().is_empty());
}

pub async fn pattern_search_can_escape_with_backslash<S: Store>(s: &S) {
    s.insert_note(&note("a", 1, "50% off"), 0).await.unwrap();
    s.insert_note(&note("b", 2, "50 off"), 0).await.unwrap();
    let hits = s.search_notes_pattern("50\\% off").await.unwrap();
    assert_eq!(bodies(hits), ["50% off"]);
}

pub async fn a_leased_claim_sets_the_expiry<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    assert!(s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (t.owner.as_deref(), t.version, t.lease_until),
        (Some("ann"), 1, Some(130))
    );
    assert!(!s.claim_task_leased("t1", "bob", 0, 101, 30).await.unwrap());
}

/// Not by its own holder either, nor once the lease has ended: that is what
/// `reclaim_expired` is for.
pub async fn a_held_task_cannot_be_claimed_and_nothing_changes<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    assert!(s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap());
    let held = s.get_task("t1").await.unwrap();
    for who in ["bob", "ann"] {
        for now in [129, 130, 131] {
            assert!(!s.claim_task_leased("t1", who, 1, now, 30).await.unwrap());
        }
    }
    assert_eq!(s.get_task("t1").await.unwrap(), held);
    assert!(s.release_task("t1", "ann", 1, 129).await.unwrap());
    assert!(s.claim_task_leased("t1", "bob", 2, 129, 30).await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.version, t.lease_until), (3, Some(159)));
}

/// Two claims as `0.1.0-alpha.1` stores them when the caller asks for no lease.
pub const CLAIMS_WITH_NO_LEASE: &str =
    "INSERT INTO tasks (id, title, state, owner, version, lease_until) VALUES
     ('given-back', 'x', 'claimed', 'ann', 1, NULL),
     ('finished', 'x', 'claimed', 'ann', 1, NULL)";

/// Expects a database that holds only `CLAIMS_WITH_NO_LEASE`.
pub async fn a_stored_claim_with_no_lease_is_freed_only_by_its_owner<S: Store>(s: &S) {
    let late = i64::MAX - 1;
    let stored = s.list_tasks(None).await.unwrap();
    assert_eq!(stored.len(), 2);
    assert!(stored.iter().all(|t| t.lease_until.is_none()));
    s.migrate().await.unwrap();
    for id in ["given-back", "finished"] {
        assert!(!s.claim_task_leased(id, "bob", 1, late, 30).await.unwrap());
        assert!(!s.reclaim_expired(id, "bob", 1, late, 30).await.unwrap());
        assert!(!s.renew_lease(id, "ann", 1, late, 30).await.unwrap());
        assert!(!s.release_task(id, "bob", 1, late).await.unwrap());
        assert!(!s.finish_task(id, "bob", 1, late, "done").await.unwrap());
        assert!(!s.assign_task(id, Some("bob"), 1, late).await.unwrap());
        assert!(!s.assign_task(id, None, 1, late).await.unwrap());
    }
    assert_eq!(s.list_tasks(None).await.unwrap(), stored);

    assert!(
        s.finish_task("finished", "ann", 1, late, "done")
            .await
            .unwrap()
    );
    assert!(s.release_task("given-back", "ann", 1, late).await.unwrap());
    assert!(
        s.claim_task_leased("given-back", "bob", 2, 100, 30)
            .await
            .unwrap()
    );
    let t = s.get_task("given-back").await.unwrap().unwrap();
    assert_eq!((t.version, t.lease_until), (3, Some(130)));
}

pub async fn renew_lease_extends_only_the_owners_live_lease<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap();
    assert!(!s.renew_lease("t1", "bob", 1, 110, 30).await.unwrap());
    assert!(s.renew_lease("t1", "ann", 1, 129, 30).await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.lease_until, t.version), (Some(159), 1));
    assert!(s.renew_lease("t1", "ann", 1, 158, 30).await.unwrap());
    assert!(!s.renew_lease("t1", "ann", 1, 188, 30).await.unwrap());
    assert!(!s.renew_lease("missing", "ann", 1, 1, 30).await.unwrap());
}

pub async fn a_lease_expires_exactly_at_its_end<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap();
    assert!(!s.reclaim_expired("t1", "bob", 1, 129, 30).await.unwrap());
    assert!(!s.renew_lease("t1", "ann", 1, 130, 30).await.unwrap());
    assert!(s.reclaim_expired("t1", "bob", 1, 130, 30).await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (t.owner.as_deref(), t.version, t.lease_until),
        (Some("bob"), 2, Some(160))
    );
    assert!(!s.reclaim_expired("t1", "cat", 2, 131, 30).await.unwrap());
}

pub async fn a_wrong_version_neither_renews_nor_reclaims<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap();
    let held = s.get_task("t1").await.unwrap();
    for wrong in [0, 2] {
        assert!(!s.renew_lease("t1", "ann", wrong, 129, 30).await.unwrap());
        for now in [130, 131] {
            assert!(
                !s.reclaim_expired("t1", "bob", wrong, now, 30)
                    .await
                    .unwrap()
            );
        }
    }
    assert_eq!(s.get_task("t1").await.unwrap(), held);
    assert!(s.renew_lease("t1", "ann", 1, 129, 30).await.unwrap());
    assert!(s.reclaim_expired("t1", "bob", 1, 159, 30).await.unwrap());
}

/// Two sessions can use one name, so only the version tells their claims apart.
pub async fn an_old_holder_with_the_same_name_cannot_renew<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap();
    assert!(s.reclaim_expired("t1", "ann", 1, 130, 30).await.unwrap());
    assert!(!s.renew_lease("t1", "ann", 1, 131, 500).await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.version, t.lease_until), (2, Some(160)));
    assert!(s.renew_lease("t1", "ann", 2, 131, 30).await.unwrap());
    s.release_task("t1", "ann", 2, 132).await.unwrap();
    s.claim_task_leased("t1", "ann", 3, 133, 30).await.unwrap();
    assert!(!s.renew_lease("t1", "ann", 2, 134, 500).await.unwrap());
}

/// Ann claims without naming a length and crashes. She is late from the second the
/// claim ends, whether or not anyone has taken over.
pub async fn an_abandoned_claim_can_be_taken_over_when_the_default_ends<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    assert!(
        s.claim_task_leased("t1", "ann", 0, 1_000, DEFAULT_LEASE_SECS)
            .await
            .unwrap()
    );
    let held = s.get_task("t1").await.unwrap();
    assert_eq!(held.as_ref().unwrap().lease_until, Some(1_900));
    assert!(!s.reclaim_expired("t1", "bob", 1, 1_899, 30).await.unwrap());

    assert!(!s.finish_task("t1", "ann", 1, 1_900, "done").await.unwrap());
    assert!(!s.renew_lease("t1", "ann", 1, 1_900, 30).await.unwrap());
    assert!(!s.release_task("t1", "ann", 1, 1_900).await.unwrap());
    assert!(
        !s.insert_note_fenced(&note("n1", 1, "late"), "t1", "ann", 1, 1_900)
            .await
            .unwrap()
    );
    assert_eq!(s.get_task("t1").await.unwrap(), held);

    assert!(s.reclaim_expired("t1", "bob", 1, 1_900, 30).await.unwrap());
    assert!(!s.finish_task("t1", "ann", 1, 1_901, "done").await.unwrap());
    assert!(s.finish_task("t1", "bob", 2, 1_901, "done").await.unwrap());
}

/// A claim, a renewal and a takeover, each just over the limit and then at it.
pub async fn a_lease_longer_than_the_limit_is_refused_and_changes_nothing<S: Store>(s: &S) {
    assert_eq!(MAX_LEASE_SECS, 8 * 60 * 60);
    let too_long = [MAX_LEASE_SECS + 1, i64::MAX];
    s.insert_task("t1", "x", 0).await.unwrap();

    let before = s.get_task("t1").await.unwrap();
    for ttl in too_long {
        let r = s.claim_task_leased("t1", "ann", 0, 100, ttl).await;
        assert!(matches!(r, Err(Error::Config(_))), "claim {ttl}: {r:?}");
    }
    assert_eq!(s.get_task("t1").await.unwrap(), before);
    let r = s.claim_task_leased("t1", "ann", 0, 100, MAX_LEASE_SECS);
    assert!(r.await.unwrap());

    let before = s.get_task("t1").await.unwrap();
    assert_eq!(before.as_ref().unwrap().lease_until, Some(28_900));
    for ttl in too_long {
        let r = s.renew_lease("t1", "ann", 1, 200, ttl).await;
        assert!(matches!(r, Err(Error::Config(_))), "renew {ttl}: {r:?}");
    }
    assert_eq!(s.get_task("t1").await.unwrap(), before);
    let r = s.renew_lease("t1", "ann", 1, 200, MAX_LEASE_SECS);
    assert!(r.await.unwrap());

    let before = s.get_task("t1").await.unwrap();
    assert_eq!(before.as_ref().unwrap().lease_until, Some(29_000));
    for ttl in too_long {
        let r = s.reclaim_expired("t1", "bob", 1, 29_000, ttl).await;
        assert!(matches!(r, Err(Error::Config(_))), "reclaim {ttl}: {r:?}");
    }
    assert_eq!(s.get_task("t1").await.unwrap(), before);
    let r = s.reclaim_expired("t1", "bob", 1, 29_000, MAX_LEASE_SECS);
    assert!(r.await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.version, t.lease_until), (2, Some(57_800)));
}

pub async fn an_open_task_cannot_be_reclaimed<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    assert!(!s.reclaim_expired("t1", "bob", 0, 1_000, 30).await.unwrap());
    assert!(
        !s.reclaim_expired("missing", "bob", 0, 1_000, 30)
            .await
            .unwrap()
    );
}

pub async fn a_negative_ttl_on_renew_leaves_an_already_expired_lease<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap();
    assert!(s.renew_lease("t1", "ann", 1, 110, -20).await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.lease_until, t.version), (Some(90), 1));
    assert!(!s.renew_lease("t1", "ann", 1, 110, 30).await.unwrap());
}

pub async fn a_negative_ttl_on_reclaim_gives_an_expired_lease<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap();
    assert!(s.reclaim_expired("t1", "bob", 1, 130, -10).await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (t.owner.as_deref(), t.version, t.lease_until),
        (Some("bob"), 2, Some(120))
    );
    assert!(s.reclaim_expired("t1", "cat", 2, 130, 30).await.unwrap());
}

pub async fn list_tasks_orders_by_id_and_filters_by_state<S: Store>(s: &S) {
    assert!(s.list_tasks(None).await.unwrap().is_empty());
    s.insert_task("b", "second", 0).await.unwrap();
    s.insert_task("a", "first", 0).await.unwrap();
    s.insert_task("c", "third", 0).await.unwrap();
    s.claim_task_leased("c", "ann", 0, 0, 30).await.unwrap();
    let ids = |v: Vec<crewlog::Task>| v.into_iter().map(|t| t.id).collect::<Vec<_>>();
    assert_eq!(ids(s.list_tasks(None).await.unwrap()), ["a", "b", "c"]);
    assert_eq!(ids(s.list_tasks(Some("open")).await.unwrap()), ["a", "b"]);
    assert_eq!(ids(s.list_tasks(Some("claimed")).await.unwrap()), ["c"]);
    assert!(s.list_tasks(Some("done")).await.unwrap().is_empty());
}

fn filter(author: Option<&str>, kind: Option<&str>, limit: Option<i64>) -> NoteFilter {
    let mut filter = NoteFilter::default();
    filter.author = author.map(Into::into);
    filter.kind = kind.map(Into::into);
    filter.limit = limit;
    filter
}

pub async fn recent_notes_are_newest_first_and_filter_by_author_and_kind<S: Store>(s: &S) {
    assert!(
        s.list_recent_notes(&filter(None, None, None))
            .await
            .unwrap()
            .is_empty()
    );
    for (arrived, (id, ts, author, kind)) in (100..).zip([
        ("a", 10, "ann", "decision"),
        ("b", 20, "bob", "observation"),
        ("c", 20, "ann", "decision"),
        ("d", 5, "bob", "decision"),
        ("e", -1, "cat", "handoff"),
    ]) {
        let n = Note::new(id, ts, author, kind, format!("body {id}"));
        s.insert_note(&n, arrived).await.unwrap();
    }
    let ids = |v: Vec<NoteSummary>| v.into_iter().map(|n| n.id).collect::<Vec<_>>();
    assert_eq!(
        ids(s
            .list_recent_notes(&filter(None, None, None))
            .await
            .unwrap()),
        ["c", "b", "a", "d", "e"]
    );
    assert_eq!(
        ids(s
            .list_recent_notes(&filter(Some("ann"), None, None))
            .await
            .unwrap()),
        ["c", "a"]
    );
    assert_eq!(
        ids(s
            .list_recent_notes(&filter(None, Some("decision"), None))
            .await
            .unwrap()),
        ["c", "a", "d"]
    );
    assert_eq!(
        ids(s
            .list_recent_notes(&filter(Some("ann"), Some("decision"), None))
            .await
            .unwrap()),
        ["c", "a"]
    );
    assert_eq!(
        ids(s
            .list_recent_notes(&filter(Some("ann"), Some("decision"), Some(1)))
            .await
            .unwrap()),
        ["c"]
    );
    assert!(
        s.list_recent_notes(&filter(Some("nobody"), None, None))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        s.list_recent_notes(&filter(None, Some("other"), None))
            .await
            .unwrap()
            .is_empty()
    );
}

/// The order of the bytes on every database, whatever its locale sorts first.
pub async fn recent_notes_of_one_second_are_in_the_byte_order_of_their_ids<S: Store>(s: &S) {
    for id in ["b", "_x", "\u{e9}", "B", "a"] {
        let n = Note::new(id, 5, "ann", "k", "x");
        s.insert_note(&n, 0).await.unwrap();
    }
    let got = s
        .list_recent_notes(&filter(None, None, None))
        .await
        .unwrap();
    let got: Vec<_> = got.into_iter().map(|n| n.id).collect();
    assert_eq!(got, ["\u{e9}", "b", "a", "_x", "B"]);
    let got = s
        .list_recent_notes(&filter(None, None, Some(2)))
        .await
        .unwrap();
    let got: Vec<_> = got.into_iter().map(|n| n.id).collect();
    assert_eq!(got, ["\u{e9}", "b"]);
}

pub async fn last_notes_are_one_per_task_newest_first<S: Store>(s: &S) {
    assert!(s.list_last_notes().await.unwrap().is_empty());
    for task in ["t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8"] {
        s.insert_task(task, "x", 0).await.unwrap();
    }
    s.insert_note(&note("loose", 100, "on no task"), 100)
        .await
        .unwrap();
    for (id, task, ts, body, arrived) in [
        ("a1", "t1", 10, "t1 old", 101),
        ("a2", "t1", 20, "t1 lower id", 102),
        ("b2", "t1", 20, "t1 higher id", 103),
        ("b1", "t2", 5, "t2 only", 104),
        ("c1", "t3", 30, &"é".repeat(201), 105),
    ] {
        let n = Note::new(id, ts, "ann", "k", body);
        s.insert_note_on_task(&n, task, arrived).await.unwrap();
    }
    let long = "é".repeat(201);
    let long_body = "b".repeat(100_000);
    let n = Note::new("long", 40, long.clone(), long.clone(), long_body);
    s.insert_note_on_task(&n, "t5", 106).await.unwrap();
    for (i, id) in ["b", "_x", "é", "B", "a"].into_iter().enumerate() {
        let n = Note::new(id, 7, "ann", "k", id);
        s.insert_note_on_task(&n, "t6", 107 + i as i64)
            .await
            .unwrap();
    }
    for (id, task) in [("B7", "t7"), ("a7", "t8")] {
        let n = Note::new(id, 8, "ann", "k", id);
        s.insert_note_on_task(&n, task, 112).await.unwrap();
    }
    let got = s.list_last_notes().await.unwrap();
    let ids: Vec<_> = got.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["long", "c1", "b2", "a7", "B7", "é", "b1"]);
    let b2 = got.iter().find(|n| n.id == "b2").unwrap();
    assert_eq!(
        (
            b2.task.as_deref(),
            b2.received_at,
            b2.body_start.as_str(),
            b2.body_bytes
        ),
        (Some("t1"), Some(103), "t1 higher id", 12)
    );
    let c1 = got.iter().find(|n| n.id == "c1").unwrap();
    assert_eq!(
        (c1.body_start.clone(), c1.body_bytes),
        ("é".repeat(200), 402)
    );
    let long = got.iter().find(|n| n.id == "long").unwrap();
    assert_eq!(long.body_start, "b".repeat(200));
    assert_eq!(long.body_bytes, 100_000);
    assert_eq!(long.author, "é".repeat(200));
    assert_eq!(long.kind, "é".repeat(200));
}

pub async fn recent_notes_limit_defaults_to_20_and_is_at_most_200<S: Store>(s: &S) {
    for ts in 1..=201 {
        let id = format!("n{ts:03}");
        let n = Note::new(id, ts, "ann", "observation", "x");
        s.insert_note(&n, ts).await.unwrap();
    }
    let ids = |v: Vec<NoteSummary>| v.into_iter().map(|n| n.id).collect::<Vec<_>>();
    let default = ids(s
        .list_recent_notes(&filter(None, None, None))
        .await
        .unwrap());
    let wanted: Vec<_> = (182..=201).rev().map(|n| format!("n{n:03}")).collect();
    assert_eq!(default, wanted);
    assert_eq!(
        ids(s
            .list_recent_notes(&filter(None, None, Some(3)))
            .await
            .unwrap()),
        ["n201", "n200", "n199"]
    );
    assert_eq!(
        s.list_recent_notes(&filter(None, None, Some(200)))
            .await
            .unwrap()
            .len(),
        200
    );
    assert!(
        s.list_recent_notes(&filter(None, None, Some(0)))
            .await
            .unwrap()
            .is_empty()
    );
    for limit in [-1, 201, i64::MAX] {
        let got = s.list_recent_notes(&filter(None, None, Some(limit))).await;
        assert_refused(got, "invalid", "limit");
    }
}

/// The start is counted in characters, not in bytes, and the length in bytes.
pub async fn a_listed_note_has_the_start_of_its_body_and_its_length<S: Store>(s: &S) {
    let e = "\u{e9}";
    let bodies = [
        String::new(),
        e.repeat(199),
        e.repeat(200),
        format!("{}x", e.repeat(200)),
        "y".repeat(100_000),
    ];
    for (ts, body) in (0..).zip(&bodies) {
        let n = Note::new(format!("n{ts}"), ts, "ann", "k", body.clone());
        s.insert_note(&n, 50 + ts).await.unwrap();
    }
    let mut got = s.list_recent_notes(&NoteFilter::default()).await.unwrap();
    got.reverse();
    let starts: Vec<_> = got.iter().map(|n| n.body_start.clone()).collect();
    let wanted = [
        String::new(),
        e.repeat(199),
        e.repeat(200),
        e.repeat(200),
        "y".repeat(200),
    ];
    assert_eq!(starts, wanted);
    let lengths: Vec<_> = got.iter().map(|n| n.body_bytes).collect();
    assert_eq!(lengths, [0, 398, 400, 401, 100_000]);
    let n = &got[1];
    assert_eq!(
        (n.id.as_str(), n.ts, n.author.as_str(), n.kind.as_str()),
        ("n1", 1, "ann", "k")
    );
    assert_eq!((n.task.as_deref(), n.received_at), (None, Some(51)));

    s.insert_task("t1", "x", 0).await.unwrap();
    let on_task = Note::new("on-task", 100, "ann", "k", "x");
    s.insert_note_on_task(&on_task, "t1", 60).await.unwrap();
    let got = s.list_recent_notes(&filter(None, None, Some(1))).await;
    assert_eq!(got.unwrap()[0].task.as_deref(), Some("t1"));
}

/// Neither has a limit of its own, so a list of notes could be too long to read.
pub async fn recent_notes_cut_a_long_author_and_kind<S: Store>(s: &S) {
    let e = "\u{e9}";
    let long = [
        e.repeat(199),
        e.repeat(200),
        e.repeat(201),
        "y".repeat(100_000),
    ];
    let wanted = [e.repeat(199), e.repeat(200), e.repeat(200), "y".repeat(200)];
    for (ts, text) in (0..).zip(&long) {
        let n = Note::new(format!("n{ts}"), ts, text.clone(), text.clone(), "b");
        s.insert_note(&n, ts).await.unwrap();
    }
    let mut got = s.list_recent_notes(&NoteFilter::default()).await.unwrap();
    got.reverse();
    let authors: Vec<_> = got.iter().map(|n| n.author.clone()).collect();
    let kinds: Vec<_> = got.iter().map(|n| n.kind.clone()).collect();
    assert_eq!(authors, wanted);
    assert_eq!(kinds, wanted);

    // A filter still takes the whole text, and `get_note` gives it.
    let whole = filter(Some(&long[2]), Some(&long[2]), None);
    let got = s.list_recent_notes(&whole).await.unwrap();
    assert_eq!(
        got.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
        ["n2"]
    );
    let note = s.get_note("n2").await.unwrap().unwrap();
    assert_eq!((note.author, note.kind), (long[2].clone(), long[2].clone()));
}

pub async fn a_filter_with_u0000_is_refused<S: Store>(s: &S) {
    for (author, kind, field) in [(Some("a\0b"), None, "author"), (None, Some("\0"), "kind")] {
        let got = s.list_recent_notes(&filter(author, kind, None)).await;
        assert_refused(got, "invalid", field);
    }
}

pub async fn finish_needs_the_live_claim_at_its_version<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    assert!(!s.finish_task("t1", "ann", 0, 100, "done").await.unwrap());
    s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap();
    assert!(!s.finish_task("t1", "bob", 1, 110, "done").await.unwrap());
    assert!(!s.finish_task("t1", "ann", 0, 110, "done").await.unwrap());
    assert!(!s.finish_task("t1", "ann", 2, 110, "done").await.unwrap());
    assert!(!s.finish_task("t1", "ann", 1, 130, "done").await.unwrap());
    assert!(s.finish_task("t1", "ann", 1, 129, "done").await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (
            t.state.as_str(),
            t.owner.as_deref(),
            t.version,
            t.lease_until
        ),
        ("done", Some("ann"), 1, None)
    );
    assert!(!s.finish_task("t1", "ann", 1, 129, "done").await.unwrap());
    assert!(!s.finish_task("t1", "ann", 1, 129, "failed").await.unwrap());
    assert!(!s.renew_lease("t1", "ann", 1, 129, 30).await.unwrap());
    assert!(!s.reclaim_expired("t1", "bob", 1, 1_000, 30).await.unwrap());
}

pub async fn a_failed_task_stays_failed<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    s.claim_task_leased("t1", "ann", 0, 0, 30).await.unwrap();
    assert!(s.finish_task("t1", "ann", 1, 5, "failed").await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (t.state.as_str(), t.owner.as_deref(), t.lease_until),
        ("failed", Some("ann"), None)
    );
    assert_eq!(s.list_tasks(Some("failed")).await.unwrap().len(), 1);
}

pub async fn finish_rejects_an_unknown_outcome<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    s.claim_task_leased("t1", "ann", 0, 0, 30).await.unwrap();
    assert!(matches!(
        s.finish_task("t1", "ann", 1, 5, "claimed").await,
        Err(Error::Config(_))
    ));
    assert!(matches!(
        s.finish_task("t1", "ann", 1, 5, "").await,
        Err(Error::Config(_))
    ));
    assert_eq!(s.get_task("t1").await.unwrap().unwrap().state, "claimed");
}

pub async fn release_reopens_the_task_and_fences_the_old_holder<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    assert!(!s.release_task("t1", "ann", 0, 100).await.unwrap());
    s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap();
    assert!(!s.release_task("t1", "bob", 1, 110).await.unwrap());
    assert!(!s.release_task("t1", "ann", 0, 110).await.unwrap());
    assert!(!s.release_task("t1", "ann", 1, 130).await.unwrap());
    assert!(s.release_task("t1", "ann", 1, 129).await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (t.state.as_str(), t.owner, t.version, t.lease_until),
        ("open", None, 2, None)
    );
    assert!(!s.finish_task("t1", "ann", 1, 129, "done").await.unwrap());
    assert!(!s.release_task("t1", "ann", 1, 129).await.unwrap());
    assert!(!s.claim_task_leased("t1", "bob", 1, 129, 30).await.unwrap());
    assert!(s.claim_task_leased("t1", "bob", 2, 129, 30).await.unwrap());
}

pub async fn a_done_task_cannot_be_released<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    s.claim_task_leased("t1", "ann", 0, 0, 30).await.unwrap();
    s.finish_task("t1", "ann", 1, 5, "done").await.unwrap();
    assert!(!s.release_task("t1", "ann", 1, 5).await.unwrap());
    assert_eq!(s.get_task("t1").await.unwrap().unwrap().state, "done");
}

pub async fn a_finished_task_cannot_be_claimed_again<S: Store>(s: &S) {
    for (id, outcome) in [("d", "done"), ("f", "failed")] {
        s.insert_task(id, "x", 0).await.unwrap();
        s.claim_task_leased(id, "ann", 0, 0, 30).await.unwrap();
        s.finish_task(id, "ann", 1, 5, outcome).await.unwrap();
        assert!(!s.claim_task_leased(id, "bob", 1, 6, 30).await.unwrap());
        let t = s.get_task(id).await.unwrap().unwrap();
        assert_eq!(
            (t.state.as_str(), t.owner.as_deref()),
            (outcome, Some("ann"))
        );
    }
}

pub async fn a_fenced_note_needs_the_live_claim_at_its_version<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    let n = |id: &str| note(id, 1, "body");
    assert!(
        !s.insert_note_fenced(&n("n0"), "t1", "ann", 0, 100)
            .await
            .unwrap()
    );
    s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap();
    assert!(
        !s.insert_note_fenced(&n("n1"), "t1", "bob", 1, 110)
            .await
            .unwrap()
    );
    assert!(
        !s.insert_note_fenced(&n("n2"), "t1", "ann", 0, 110)
            .await
            .unwrap()
    );
    assert!(
        !s.insert_note_fenced(&n("n3"), "t1", "ann", 1, 130)
            .await
            .unwrap()
    );
    assert!(
        !s.insert_note_fenced(&n("n4"), "nope", "ann", 1, 110)
            .await
            .unwrap()
    );
    assert_eq!(s.count_notes().await.unwrap(), 0);
    assert!(
        s.insert_note_fenced(&n("n5"), "t1", "ann", 1, 129)
            .await
            .unwrap()
    );
    assert_eq!(s.count_notes().await.unwrap(), 1);
    assert_eq!(s.get_note("n5").await.unwrap().unwrap().body, "body");
}

pub async fn a_fenced_note_is_refused_after_takeover_release_or_finish<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap();
    s.reclaim_expired("t1", "bob", 1, 130, 30).await.unwrap();
    assert!(
        !s.insert_note_fenced(&note("a", 1, "x"), "t1", "ann", 1, 131)
            .await
            .unwrap()
    );
    assert!(
        s.insert_note_fenced(&note("b", 1, "x"), "t1", "bob", 2, 131)
            .await
            .unwrap()
    );
    s.release_task("t1", "bob", 2, 131).await.unwrap();
    assert!(
        !s.insert_note_fenced(&note("c", 1, "x"), "t1", "bob", 2, 131)
            .await
            .unwrap()
    );
    s.claim_task_leased("t1", "cat", 3, 131, 30).await.unwrap();
    s.finish_task("t1", "cat", 4, 140, "done").await.unwrap();
    assert!(
        !s.insert_note_fenced(&note("d", 1, "x"), "t1", "cat", 4, 140)
            .await
            .unwrap()
    );
    assert_eq!(s.count_notes().await.unwrap(), 1);
}

pub async fn a_fenced_note_retry_is_idempotent<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    s.claim_task_leased("t1", "ann", 0, 0, 30).await.unwrap();
    let n = note("n1", 1, "once");
    assert!(s.insert_note_fenced(&n, "t1", "ann", 1, 5).await.unwrap());
    assert!(s.insert_note_fenced(&n, "t1", "ann", 1, 6).await.unwrap());
    assert_eq!(s.count_notes().await.unwrap(), 1);
}

/// When the task was made and when it last changed, the same from both readers.
async fn times<S: Store>(s: &S, id: &str) -> (Option<i64>, Option<i64>) {
    let t = s.get_task(id).await.unwrap().unwrap();
    let all = s.list_tasks(None).await.unwrap();
    let listed = all.iter().find(|t| t.id == id).unwrap();
    assert_eq!(
        (listed.created_at, listed.updated_at),
        (t.created_at, t.updated_at)
    );
    (t.created_at, t.updated_at)
}

pub async fn a_new_task_is_made_and_changed_at_the_time_given<S: Store>(s: &S) {
    for (id, now) in [("a", 0), ("b", 100), ("c", i64::MAX)] {
        s.insert_task(id, "x", now).await.unwrap();
        assert_eq!(times(s, id).await, (Some(now), Some(now)));
    }
    let t = s.get_task("a").await.unwrap().unwrap();
    assert_eq!(
        (t.repo, t.assignee, t.created_by, t.brief),
        (None, None, None, None)
    );
}

pub async fn a_task_changes_at_every_step_but_a_renewal<S: Store>(s: &S) {
    s.insert_task("t1", "x", 10).await.unwrap();
    assert!(s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap());
    assert_eq!(times(s, "t1").await, (Some(10), Some(100)));

    assert!(s.renew_lease("t1", "ann", 1, 110, 30).await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!(t.lease_until, Some(140), "the renewal took effect");
    assert_eq!(times(s, "t1").await, (Some(10), Some(100)));

    assert!(s.reclaim_expired("t1", "bob", 1, 140, 30).await.unwrap());
    assert_eq!(times(s, "t1").await, (Some(10), Some(140)));
    assert!(s.release_task("t1", "bob", 2, 150).await.unwrap());
    assert_eq!(times(s, "t1").await, (Some(10), Some(150)));
    assert!(s.claim_task_leased("t1", "ann", 3, 160, 30).await.unwrap());
    assert!(s.finish_task("t1", "ann", 4, 170, "done").await.unwrap());
    assert_eq!(times(s, "t1").await, (Some(10), Some(170)));

    s.insert_task("t2", "x", 20).await.unwrap();
    assert!(s.claim_task_leased("t2", "ann", 0, 200, 30).await.unwrap());
    assert!(s.finish_task("t2", "ann", 1, 210, "failed").await.unwrap());
    assert_eq!(times(s, "t2").await, (Some(20), Some(210)));
    assert_eq!(times(s, "t1").await, (Some(10), Some(170)));
}

pub async fn a_refused_call_or_a_note_leaves_the_task_unchanged<S: Store>(s: &S) {
    s.insert_task("t1", "x", 10).await.unwrap();
    let open = s.get_task("t1").await.unwrap();
    assert!(s.insert_task("t1", "again", 90).await.is_err());
    assert!(!s.claim_task_leased("t1", "ann", 1, 90, 30).await.unwrap());
    assert_eq!(s.get_task("t1").await.unwrap(), open);

    assert!(s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap());
    let held = s.get_task("t1").await.unwrap();
    assert!(!s.claim_task_leased("t1", "bob", 1, 110, 30).await.unwrap());
    assert!(!s.reclaim_expired("t1", "bob", 1, 129, 30).await.unwrap());
    assert!(!s.renew_lease("t1", "bob", 1, 110, 30).await.unwrap());
    assert!(!s.finish_task("t1", "bob", 1, 110, "done").await.unwrap());
    assert!(!s.release_task("t1", "ann", 0, 110).await.unwrap());
    let n = note("n1", 1, "x");
    assert!(s.insert_note_fenced(&n, "t1", "ann", 1, 110).await.unwrap());
    assert_eq!(s.get_task("t1").await.unwrap(), held);
}

/// The writer's clock is far off; a retry keeps the time of the first arrival.
pub async fn a_note_keeps_the_time_it_was_first_received<S: Store>(s: &S) {
    let mut n = note("n1", 5, "hello");
    n.task = Some("t1".into());
    n.received_at = Some(1);
    s.insert_note(&n, 1_000).await.unwrap();
    s.insert_note(&n, 2_000).await.unwrap();
    let mut stored = note("n1", 5, "hello");
    stored.received_at = Some(1_000);
    assert_eq!(s.get_note("n1").await.unwrap(), Some(stored.clone()));
    assert_eq!(s.search_notes("ell").await.unwrap(), [stored.clone()]);
    assert_eq!(s.search_notes_pattern("h%").await.unwrap(), [stored]);
}

pub async fn a_note_under_a_claim_keeps_its_task_and_time<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap();
    s.insert_note(&note("plain", 1, "first"), 105)
        .await
        .unwrap();
    let mut n = note("n1", 9_999, "second");
    n.task = Some("other".into());
    n.received_at = Some(1);
    for now in [110, 120] {
        let written = s.insert_note_fenced(&n, "t1", "ann", 1, now).await;
        assert!(written.unwrap());
    }
    let again = note("plain", 1, "x");
    let taken = s.insert_note_fenced(&again, "t1", "ann", 1, 120);
    assert!(taken.await.unwrap(), "the id is there already");
    s.finish_task("t1", "ann", 1, 125, "done").await.unwrap();

    let found = s.search_notes("").await.unwrap();
    let got: Vec<_> = found
        .iter()
        .map(|n| (n.id.as_str(), n.ts, n.task.as_deref(), n.received_at))
        .collect();
    assert_eq!(
        got,
        [
            ("plain", 1, None, Some(105)),
            ("n1", 9_999, Some("t1"), Some(110)),
        ]
    );
}

fn assert_invalid<T: std::fmt::Debug>(got: Result<T, Error>, what: &str) {
    assert_refused(got, "invalid", what);
}

fn assert_refused<T: std::fmt::Debug>(got: Result<T, Error>, word: &str, what: &str) {
    match got {
        Err(Error::Refused { code, message }) => {
            assert_eq!(code, word, "{what}");
            assert!(message.contains(what), "{message:?} should name {what}");
        }
        other => panic!("{what}: expected a refusal, got {other:?}"),
    }
}

pub async fn text_with_a_zero_byte_is_refused_and_changes_nothing<S: Store>(s: &S) {
    const BAD: &str = "a\0b";
    s.insert_task("held", "x", 0).await.unwrap();
    s.insert_task("open", "x", 0).await.unwrap();
    assert!(s.claim_task_leased("held", "ann", 0, 0, 30).await.unwrap());
    let before = s.list_tasks(None).await.unwrap();

    for (field, n) in [
        ("id", Note::new(BAD, 1, "ann", "k", "b")),
        ("author", Note::new("n1", 1, BAD, "k", "b")),
        ("kind", Note::new("n1", 1, "ann", BAD, "b")),
        ("body", Note::new("n1", 1, "ann", "k", BAD)),
    ] {
        assert_invalid(s.insert_note(&n, 0).await, field);
        assert_invalid(s.insert_note_fenced(&n, "held", "ann", 1, 1).await, field);
        assert_invalid(s.insert_note_on_task(&n, "held", 1).await, field);
    }
    let good = note("n1", 1, "b");
    assert_invalid(s.insert_note_on_task(&good, BAD, 1).await, "task");
    assert_invalid(s.insert_task(BAD, "x", 0).await, "id");
    assert_invalid(s.insert_task("t2", BAD, 0).await, "title");
    assert_invalid(s.claim_task_leased("open", BAD, 0, 0, 30).await, "owner");
    assert_invalid(s.reclaim_expired("held", BAD, 1, 30, 30).await, "owner");

    assert_eq!(s.count_notes().await.unwrap(), 0);
    assert_eq!(s.list_tasks(None).await.unwrap(), before);
}

pub async fn an_id_of_1024_bytes_is_stored_and_1025_is_refused<S: Store>(s: &S) {
    let longest = "é".repeat(512);
    let too_long = format!("{longest}a");
    assert_eq!((longest.len(), too_long.len()), (1024, 1025));
    s.insert_task("held", "x", 0).await.unwrap();
    assert!(s.claim_task_leased("held", "ann", 0, 0, 30).await.unwrap());

    s.insert_task(&longest, "x", 0).await.unwrap();
    s.insert_note(&note(&longest, 1, "plain"), 0).await.unwrap();
    let fenced = note(&"f".repeat(1024), 2, "fenced");
    assert!(
        s.insert_note_fenced(&fenced, "held", "ann", 1, 1)
            .await
            .unwrap()
    );
    assert!(s.get_task(&longest).await.unwrap().is_some());
    assert!(s.get_note(&longest).await.unwrap().is_some());

    assert_invalid(s.insert_task(&too_long, "x", 0).await, "id");
    let long_note = note(&too_long, 3, "long");
    assert_invalid(s.insert_note(&long_note, 0).await, "id");
    assert_invalid(
        s.insert_note_fenced(&long_note, "held", "ann", 1, 1).await,
        "id",
    );
    assert_invalid(s.insert_note_on_task(&long_note, "held", 1).await, "id");
    assert_eq!(s.count_notes().await.unwrap(), 2);
    assert_eq!(s.list_tasks(None).await.unwrap().len(), 2);
}

fn new_task(id: &str) -> NewTask {
    let mut new = NewTask::new(id, "Fix the login test", "server/lead");
    new.brief = Some("Run it 50 times.\nFind why it fails; it's not \"é\".".into());
    new.repo = Some("web".into());
    new.assignee = Some("pc".into());
    new
}

/// Creates the task and reads it back.
async fn create<S: Store>(s: &S, new: &NewTask, now: i64) {
    assert!(s.create_task(new, now).await.unwrap().created, "{new:?}");
    let t = s.get_task(&new.id).await.unwrap().unwrap();
    assert_eq!(
        (t.title.as_str(), t.state.as_str(), t.owner, t.version),
        (new.title.as_str(), "open", None, 0)
    );
    assert_eq!(t.lease_until, None);
    assert_eq!((t.created_at, t.updated_at), (Some(now), Some(now)));
    assert_eq!(t.created_by.as_ref(), Some(&new.created_by));
    assert_eq!(
        (&t.brief, &t.repo, &t.assignee),
        (&new.brief, &new.repo, &new.assignee)
    );
}

pub async fn a_created_task_keeps_every_field_and_lists_without_its_brief<S: Store>(s: &S) {
    create(s, &new_task("t1"), 100).await;
    create(s, &NewTask::new("t2", "x", "ann"), 200).await;
    let mut listed = s.get_task("t1").await.unwrap().unwrap();
    listed.brief = None;
    let all = [listed, s.get_task("t2").await.unwrap().unwrap()];
    assert_eq!(s.list_tasks(None).await.unwrap(), all);
    assert_eq!(s.list_tasks(Some("open")).await.unwrap(), all);
    let claim = s.claim_task_leased("t1", "pc/bob", 0, 300, 30).await;
    assert!(claim.unwrap());
}

/// Also once the task was claimed, released and finished, and for another assignee.
pub async fn repeating_a_create_changes_nothing<S: Store>(s: &S) {
    let mut new = new_task("t1");
    create(s, &new, 100).await;
    let ann = "pc/ann";
    for step in ["created", "claimed", "released", "finished"] {
        let done = match step {
            "claimed" => s.claim_task_leased("t1", ann, 0, 110, 30).await,
            "released" => s.release_task("t1", ann, 1, 120).await,
            "finished" => {
                assert!(s.claim_task_leased("t1", ann, 2, 130, 30).await.unwrap());
                s.finish_task("t1", ann, 3, 140, "done").await
            }
            _ => Ok(true),
        };
        assert!(done.unwrap(), "{step}");
        let before = s.get_task("t1").await.unwrap();
        for assignee in [Some("pc"), Some("other"), None] {
            new.assignee = assignee.map(Into::into);
            let again = s.create_task(&new, 999).await.unwrap();
            assert!(!again.created, "{step}, {assignee:?}");
        }
        assert_eq!(s.get_task("t1").await.unwrap(), before, "{step}");
    }
    assert_eq!(s.list_tasks(None).await.unwrap().len(), 1);
}

type Change = fn(&mut NewTask);

pub async fn a_create_that_differs_already_exists_and_changes_nothing<S: Store>(s: &S) {
    const CHANGES: [(&str, Change); 7] = [
        ("title", |t| t.title.push('.')),
        ("title", |t| t.title.make_ascii_lowercase()),
        ("brief", |t| t.brief = Some("Run it 51 times.".into())),
        ("brief", |t| t.brief = None),
        ("repo", |t| t.repo = Some("Web".into())),
        ("repo", |t| t.repo = None),
        ("created_by", |t| t.created_by = "server/Lead".into()),
    ];
    let full = new_task("full");
    let bare = NewTask::new("bare", "x", "ann");
    create(s, &full, 100).await;
    create(s, &bare, 100).await;
    s.insert_task("inserted", "x", 100).await.unwrap();
    let before = (
        s.get_task("full").await.unwrap(),
        s.list_tasks(None).await.unwrap(),
    );

    for (field, change) in CHANGES {
        let mut other = full.clone();
        change(&mut other);
        let got = s.create_task(&other, 999).await;
        assert_refused(got, "already_exists", field);
    }
    let mut other = bare.clone();
    other.brief = full.brief;
    assert_refused(s.create_task(&other, 999).await, "already_exists", "brief");
    let mut other = bare;
    other.repo = full.repo;
    assert_refused(s.create_task(&other, 999).await, "already_exists", "repo");
    let other = NewTask::new("inserted", "x", "ann");
    let got = s.create_task(&other, 999).await;
    assert_refused(got, "already_exists", "created_by");
    assert!(s.insert_task("full", "again", 999).await.is_err());

    let after = (
        s.get_task("full").await.unwrap(),
        s.list_tasks(None).await.unwrap(),
    );
    assert_eq!(after, before);
}

type SetField = fn(&mut NewTask, String);
const SET_BRIEF: SetField = |t, v| t.brief = Some(v);
const NAMES: [(&str, SetField); 3] = [
    ("created_by", |t, v| t.created_by = v),
    ("repo", |t, v| t.repo = Some(v)),
    ("assignee", |t, v| t.assignee = Some(v)),
];

/// The limits count bytes: `é` has two.
pub async fn a_brief_and_names_are_stored_up_to_their_limit<S: Store>(s: &S) {
    let brief = ("brief", 32_768, SET_BRIEF);
    let names = NAMES.map(|(field, set)| (field, 200, set));
    for (field, max, set) in [brief].into_iter().chain(names) {
        let longest = "é".repeat(max / 2);
        for (i, value) in ["a".to_owned(), longest.clone()].into_iter().enumerate() {
            let mut new = NewTask::new(format!("{field}-{i}"), "x", "ann");
            set(&mut new, value);
            create(s, &new, 0).await;
        }
        for value in [String::new(), format!("{longest}a")] {
            let mut new = NewTask::new("refused", "x", "ann");
            set(&mut new, value);
            assert_invalid(s.create_task(&new, 0).await, field);
        }
    }
    assert_eq!(s.get_task("refused").await.unwrap(), None);
}

pub async fn a_new_task_with_bad_text_is_refused_and_changes_nothing<S: Store>(s: &S) {
    for (field, set) in NAMES {
        for (i, good) in ["pc", "PC", "pc/alice", "a/b/c", "zoë", "a.b_c-d:1"]
            .into_iter()
            .enumerate()
        {
            let mut new = NewTask::new(format!("{field}-{i}"), "x", "ann");
            set(&mut new, good.into());
            create(s, &new, 0).await;
        }
    }
    let before = s.list_tasks(None).await.unwrap();

    for (field, set) in NAMES {
        for bad in [
            "a b", " a", "a\t", "a\nb", "a\u{7f}", "a\u{a0}b", "a\0b", "/", "/a", "a/", "a//b",
        ] {
            let mut new = NewTask::new("t1", "x", "ann");
            set(&mut new, bad.into());
            assert_invalid(s.create_task(&new, 0).await, field);
        }
    }
    let too_long = "i".repeat(1025);
    for (field, id, title, brief) in [
        ("id", "a\0b", "x", "x"),
        ("id", too_long.as_str(), "x", "x"),
        ("title", "t1", "a\0b", "x"),
        ("brief", "t1", "x", "a\0b"),
    ] {
        let mut new = NewTask::new(id, title, "ann");
        new.brief = Some(brief.into());
        assert_invalid(s.create_task(&new, 0).await, field);
    }
    assert_eq!(s.list_tasks(None).await.unwrap(), before);
}

/// Whatever state the task is in, and with the longest ids. What the caller put in
/// `task` and `received_at` is not written.
pub async fn a_note_on_a_task_needs_no_claim_and_keeps_its_task_and_time<S: Store>(s: &S) {
    let longest = "é".repeat(512);
    let notes = [
        ("n1", "open"),
        ("n2", "held"),
        ("n3", "lapsed"),
        ("n4", "done"),
        ("n5", "failed"),
        (&longest, &longest),
    ];
    for (_, task) in notes {
        s.insert_task(task, "x", 0).await.unwrap();
    }
    for (id, ttl) in [
        ("held", 900),
        ("lapsed", 30),
        ("done", 900),
        ("failed", 900),
    ] {
        assert!(s.claim_task_leased(id, "ann", 0, 100, ttl).await.unwrap());
    }
    for id in ["done", "failed"] {
        assert!(s.finish_task(id, "ann", 1, 110, id).await.unwrap());
    }
    let before = s.list_tasks(None).await.unwrap();

    for (id, task) in notes {
        let mut n = Note::new(id, 7, "lead", "decision", "x");
        n.task = Some("other".into());
        n.received_at = Some(1);
        s.insert_note_on_task(&n, task, 200).await.unwrap();
        n.task = Some(task.into());
        n.received_at = Some(200);
        assert_eq!(s.get_note(id).await.unwrap().as_ref(), Some(&n));
        assert_eq!(s.list_notes(task).await.unwrap(), [n]);
    }
    assert_eq!(s.list_tasks(None).await.unwrap(), before);
}

pub async fn a_note_on_a_task_that_does_not_exist_is_refused_and_not_written<S: Store>(s: &S) {
    let n = note("n1", 1, "t1");
    let refuse = async |task: &str| {
        let got = s.insert_note_on_task(&n, task, 100).await;
        assert_refused(got, "no_such_task", task);
    };
    refuse("t1").await;
    s.insert_task("t1", "x", 0).await.unwrap();
    for task in ["t2", "T1", "t1 ", "t%", "t_", ""] {
        refuse(task).await;
        assert!(s.list_notes(task).await.unwrap().is_empty(), "{task:?}");
    }
    assert_eq!(s.count_notes().await.unwrap(), 0);

    s.insert_note_on_task(&n, "t1", 200).await.unwrap();
    let stored = s.get_note("n1").await.unwrap().unwrap();
    assert_eq!(stored.received_at, Some(200));
}

/// Also when the id is that of another note.
pub async fn a_repeated_note_on_a_task_changes_nothing<S: Store>(s: &S) {
    for id in ["t1", "t2"] {
        s.insert_task(id, "x", 0).await.unwrap();
    }
    s.insert_note(&note("plain", 1, "first"), 100)
        .await
        .unwrap();
    let on_task = note("on t1", 2, "first");
    s.insert_note_on_task(&on_task, "t1", 100).await.unwrap();
    let before = s.search_notes("").await.unwrap();

    for id in ["plain", "on t1"] {
        for task in ["t1", "t2", "missing"] {
            let again = note(id, 9, "second");
            s.insert_note_on_task(&again, task, 200).await.unwrap();
        }
        s.insert_note(&note(id, 9, "second"), 200).await.unwrap();
    }
    assert_eq!(s.search_notes("").await.unwrap(), before);
    assert_eq!(s.list_notes("t1").await.unwrap(), before[1..]);
    assert!(s.list_notes("t2").await.unwrap().is_empty());
}

/// Ordered by the writers' `ts`, then by id, and not by when the notes arrived.
pub async fn a_tasks_notes_are_listed_oldest_first_and_no_others<S: Store>(s: &S) {
    for id in ["t1", "T1", "t2"] {
        s.insert_task(id, "x", 0).await.unwrap();
    }
    assert!(s.claim_task_leased("t1", "ann", 0, 0, 900).await.unwrap());
    assert!(s.list_notes("t1").await.unwrap().is_empty());

    for (arrived, (id, ts, task)) in (100..).zip([
        ("c", 20, "t1"),
        ("b", 20, "t1"),
        ("d", -5, "t1"),
        ("a", 30, "t1"),
        ("e", 1, "t2"),
        ("f", 1, "T1"),
    ]) {
        let n = note(id, ts, "about t1");
        s.insert_note_on_task(&n, task, arrived).await.unwrap();
    }
    let fenced = note("g", 25, "x");
    assert!(
        s.insert_note_fenced(&fenced, "t1", "ann", 1, 200)
            .await
            .unwrap()
    );
    s.insert_note(&note("t1", 1, "t1"), 300).await.unwrap();

    for (task, want) in [
        ("t1", &["d", "b", "c", "g", "a"][..]),
        ("t2", &["e"]),
        ("T1", &["f"]),
        ("t_", &[]),
        ("t%", &[]),
        ("missing", &[]),
    ] {
        let mut stored = Vec::new();
        for id in want {
            stored.push(s.get_note(id).await.unwrap().unwrap());
        }
        assert_eq!(s.list_notes(task).await.unwrap(), stored, "{task}");
    }
}

pub async fn after_a_takeover_the_new_holder_lists_what_the_crashed_one_wrote<S: Store>(s: &S) {
    s.insert_task("t1", "x", 0).await.unwrap();
    assert!(s.claim_task_leased("t1", "ann", 0, 100, 30).await.unwrap());
    let begun = note("begun", 110, "the migration is half done");
    assert!(
        s.insert_note_fenced(&begun, "t1", "ann", 1, 110)
            .await
            .unwrap()
    );
    assert!(s.reclaim_expired("t1", "bob", 1, 130, 30).await.unwrap());
    let late = note("late", 131, "x");
    assert!(
        !s.insert_note_fenced(&late, "t1", "ann", 1, 131)
            .await
            .unwrap()
    );
    let correction = note("correction", 132, "leave the old table alone");
    s.insert_note_on_task(&correction, "t1", 132).await.unwrap();

    let found = s.list_notes("t1").await.unwrap();
    let ids: Vec<_> = found.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["begun", "correction"]);
}

/// The name a task is for, the name that asks for it, and whether it may have it.
const ADDRESSEES: [(&str, &str, bool); 30] = [
    ("pc", "pc", true),
    ("pc", "pc/alice", true),
    ("pc", "pc/alice/tests", true),
    ("pc", "pc/", true),
    ("pc", "", false),
    ("pc", "/", false),
    ("pc", "p", false),
    ("pc", "pc2", false),
    ("pc", "pc2/alice", false),
    ("pc", "pc-2", false),
    ("pc", "pc alice", false),
    ("pc", " pc", false),
    ("pc", "/pc", false),
    ("pc", "PC", false),
    ("pc", "PC/alice", false),
    ("pc", "box/w3", false),
    ("pc", "box/pc", false),
    ("pc", "box/pc/alice", false),
    ("pc/alice", "pc/alice", true),
    ("pc/alice", "pc/alice/tests", true),
    ("pc/alice", "pc", false),
    ("pc/alice", "pc/", false),
    ("pc/alice", "pc/bob", false),
    ("pc/alice", "pc/alice2", false),
    ("p%", "pc/alice", false),
    ("p_", "pc", false),
    ("zoë", "zoë/日本", true),
    ("zoë", "zoe/w", false),
    ("🦀", "🦀/w", true),
    ("🦀", "🦀🦀/w", false),
];

/// An open task for `assignee`, made at 0.
async fn addressed<S: Store>(s: &S, id: &str, assignee: Option<&str>) {
    let mut new = NewTask::new(id, "x", "lead");
    new.assignee = assignee.map(Into::into);
    create(s, &new, 0).await;
}

/// An open task, and one whose claim has just ended.
pub async fn a_task_goes_only_to_whom_it_is_for<S: Store>(s: &S) {
    for (i, (assignee, owner, theirs)) in ADDRESSEES.into_iter().enumerate() {
        let (open, lapsed) = (format!("open-{i}"), format!("lapsed-{i}"));
        addressed(s, &open, Some(assignee)).await;
        addressed(s, &lapsed, Some(assignee)).await;
        let claim = s.claim_task_leased(&lapsed, assignee, 0, 100, 30).await;
        assert!(claim.unwrap(), "{assignee}");

        for (id, version) in [(&open, 0), (&lapsed, 1)] {
            let before = s.get_task(id).await.unwrap().unwrap();
            let got = match version {
                0 => s.claim_task_leased(id, owner, 0, 130, 30).await,
                _ => s.reclaim_expired(id, owner, 1, 130, 30).await,
            };
            let mut after = before.clone();
            if theirs {
                assert!(got.unwrap(), "{id}: {assignee}, {owner}");
                after.state = "claimed".into();
                after.owner = Some(owner.into());
                after.version = version + 1;
                after.lease_until = Some(160);
                after.updated_at = Some(130);
            } else {
                assert_refused(got, "not_for_you", &format!("{id} is for {assignee}, not "));
            }
            let stored = s.get_task(id).await.unwrap();
            assert_eq!(stored, Some(after), "{id}: {assignee}, {owner}");
        }
    }
}

pub async fn a_task_for_nobody_goes_to_anyone<S: Store>(s: &S) {
    for (i, owner) in ["", "/", "pc", "box/w3"].into_iter().enumerate() {
        let id = format!("t{i}");
        addressed(s, &id, None).await;
        assert!(s.claim_task_leased(&id, owner, 0, 100, 30).await.unwrap());
        assert!(s.reclaim_expired(&id, owner, 1, 130, 30).await.unwrap());
    }
}

/// A pattern search orders notes of one second by id, as a keyword search does.
pub async fn pattern_search_orders_notes_of_one_second_by_id<S: Store>(s: &S) {
    for id in ["c", "a", "b"] {
        s.insert_note(&note(id, 7, "deploy web"), 0).await.unwrap();
    }
    let ids = |found: Vec<Note>| found.into_iter().map(|n| n.id).collect::<Vec<_>>();
    assert_eq!(
        ids(s.search_notes_pattern("deploy%").await.unwrap()),
        ["a", "b", "c"]
    );
}

/// A keyword search orders notes of one second by id, as a pattern search does.
pub async fn keyword_search_orders_notes_of_one_second_by_id<S: Store>(s: &S) {
    for id in ["c", "a", "b"] {
        s.insert_note(&note(id, 7, "deploy web"), 0).await.unwrap();
    }
    let ids = |found: Vec<Note>| found.into_iter().map(|n| n.id).collect::<Vec<_>>();
    assert_eq!(
        ids(s.search_notes("deploy").await.unwrap()),
        ["a", "b", "c"]
    );
}

/// A note is read by its exact id, not as a pattern.
pub async fn a_note_is_read_by_its_exact_id<S: Store>(s: &S) {
    s.insert_note(&note("N", 1, "x"), 0).await.unwrap();
    for id in ["n", "N%", "N_"] {
        assert_eq!(s.get_note(id).await.unwrap(), None, "{id}");
    }
    assert!(s.get_note("N").await.unwrap().is_some());
}

/// A fenced note matches its task and owner exactly, not as a pattern.
pub async fn a_fenced_note_needs_the_exact_task_and_owner<S: Store>(s: &S) {
    s.insert_task("T", "x", 0).await.unwrap();
    assert!(s.claim_task_leased("T", "Ann", 0, 100, 30).await.unwrap());
    let n = note("n", 1, "x");
    for (task, owner) in [("t", "Ann"), ("T%", "Ann"), ("T", "ann"), ("T", "%")] {
        assert!(
            !s.insert_note_fenced(&n, task, owner, 1, 110).await.unwrap(),
            "{task:?}, {owner:?}"
        );
    }
    assert_eq!(s.count_notes().await.unwrap(), 0);
    assert!(s.insert_note_fenced(&n, "T", "Ann", 1, 110).await.unwrap());
    assert_eq!(s.count_notes().await.unwrap(), 1);
}

/// Until its lease ends, a task is out of reach for everybody alike.
pub async fn a_task_whose_claim_ends_still_waits_for_whom_it_is_for<S: Store>(s: &S) {
    for (now, ended) in [(129, false), (130, true), (131, true)] {
        let id = format!("t{now}");
        addressed(s, &id, Some("pc")).await;
        let claim = s.claim_task_leased(&id, "pc/alice", 0, 100, 30).await;
        assert!(claim.unwrap());
        let held = s.get_task(&id).await.unwrap();

        let other = s.reclaim_expired(&id, "box/w3", 1, now, 30).await;
        if ended {
            assert_refused(other, "not_for_you", "is for pc, not box/w3");
        } else {
            assert!(!other.unwrap(), "at {now}");
        }
        assert_eq!(s.get_task(&id).await.unwrap(), held, "at {now}");
        let theirs = s.reclaim_expired(&id, "pc/bob", 1, now, 30).await;
        assert_eq!(theirs.unwrap(), ended, "at {now}");
    }
}

pub async fn a_task_given_back_is_still_for_the_same_name<S: Store>(s: &S) {
    addressed(s, "t1", Some("pc")).await;
    let claim = s.claim_task_leased("t1", "pc/alice", 0, 100, 30).await;
    assert!(claim.unwrap());
    assert!(s.release_task("t1", "pc/alice", 1, 110).await.unwrap());
    let other = s.claim_task_leased("t1", "box/w3", 2, 120, 30).await;
    assert_refused(other, "not_for_you", "t1 is for pc, not box/w3");
    let theirs = s.claim_task_leased("t1", "pc/bob", 2, 120, 30).await;
    assert!(theirs.unwrap());
}

/// Up to `0.2.0-alpha.2` anyone could claim a task, so a board can have such claims.
pub async fn a_holder_that_the_task_is_not_for_can_go_on_until_its_claim_ends<S: Store>(s: &S) {
    let mut board = Snapshot::default();
    for id in ["done", "given back", "lapsed"] {
        let mut t = Task::new(id, "x");
        t.state = "claimed".into();
        t.owner = Some("box/w3".into());
        t.assignee = Some("pc".into());
        t.lease_until = Some(130);
        board.tasks.push(t);
    }
    s.restore(&board, 0).await.unwrap();
    let w3 = "box/w3";
    for id in ["done", "given back", "lapsed"] {
        assert!(s.renew_lease(id, w3, 1, 129, 30).await.unwrap(), "{id}");
        let n = note(id, 1, "x");
        let written = s.insert_note_fenced(&n, id, w3, 1, 158).await;
        assert!(written.unwrap(), "{id}");
    }
    assert!(s.finish_task("done", w3, 1, 158, "done").await.unwrap());
    assert!(s.release_task("given back", w3, 1, 158).await.unwrap());
    let again = s.reclaim_expired("lapsed", w3, 1, 159, 30).await;
    assert_refused(again, "not_for_you", "lapsed is for pc, not box/w3");
    let theirs = s.reclaim_expired("lapsed", "pc/ann", 1, 159, 30).await;
    assert!(theirs.unwrap());
}

/// `false` says that the task is not there to be had at this version, whoever asks.
pub async fn a_claim_that_nobody_could_win_is_false_and_not_a_refusal<S: Store>(s: &S) {
    for id in ["open", "held", "lapsed", "done"] {
        addressed(s, id, Some("pc")).await;
    }
    for (id, ttl) in [("held", 900), ("lapsed", 30), ("done", 900)] {
        assert!(s.claim_task_leased(id, "pc", 0, 100, ttl).await.unwrap());
    }
    assert!(s.finish_task("done", "pc", 1, 110, "done").await.unwrap());
    let before = s.list_tasks(None).await.unwrap();

    for who in ["pc", "box/w3"] {
        for (id, version) in [
            ("open", -1),
            ("open", 1),
            ("held", 1),
            ("lapsed", 1),
            ("done", 1),
            ("missing", 0),
        ] {
            let got = s.claim_task_leased(id, who, version, 130, 30).await;
            assert!(!got.unwrap(), "{who} claims {id} at {version}");
        }
        for (id, version) in [
            ("open", 0),
            ("held", 1),
            ("lapsed", 0),
            ("lapsed", 2),
            ("done", 1),
            ("missing", 0),
        ] {
            let got = s.reclaim_expired(id, who, version, 130, 30).await;
            assert!(!got.unwrap(), "{who} takes over {id} at {version}");
        }
    }
    assert_eq!(s.list_tasks(None).await.unwrap(), before);
}

/// A name can be as long as a request, so it is shown as an id is (ADR 0081).
pub async fn a_refusal_shows_an_odd_or_long_name_in_quotes_or_cut<S: Store>(s: &S) {
    addressed(s, "t1", Some("pc/alice")).await;
    addressed(s, "the task", Some("pc")).await;
    let long = "w".repeat(5_000);
    for (id, owner, says) in [
        ("t1", "box/w3", "t1 is for pc/alice, not box/w3".to_owned()),
        ("t1", "", "t1 is for pc/alice, not \"\"".to_owned()),
        (
            "the task",
            "a b\n",
            r#""the task" is for pc, not "a b\n""#.to_owned(),
        ),
        (
            "t1",
            &long,
            format!("t1 is for pc/alice, not {}... (5000 bytes)", &long[..100]),
        ),
    ] {
        match s.claim_task_leased(id, owner, 0, 100, 30).await {
            Err(Error::Refused { message, .. }) => assert_eq!(message, says),
            other => panic!("{owner:?}: {other:?}"),
        }
    }
}

/// Whatever the task was assigned to before, and also to the same name again.
pub async fn assigning_an_open_task_changes_whom_it_is_for<S: Store>(s: &S) {
    create(s, &new_task("t1"), 10).await;
    let mut expected = s.get_task("t1").await.unwrap().unwrap();
    let steps = [Some("box/w3"), Some("box/w3"), None, None, Some("pc")];
    for (version, assignee) in (0..).zip(steps) {
        let now = 100 + version;
        let assigned = s.assign_task("t1", assignee, version, now).await;
        assert!(assigned.unwrap(), "{assignee:?}");
        expected.assignee = assignee.map(Into::into);
        expected.version = version + 1;
        expected.updated_at = Some(now);
        let stored = s.get_task("t1").await.unwrap();
        assert_eq!(stored.as_ref(), Some(&expected));
    }
    let again = s.create_task(&new_task("t1"), 999).await.unwrap();
    assert!(!again.created, "the maker may ask again");
    assert_eq!(s.get_task("t1").await.unwrap(), Some(expected));
}

/// Alice and the box have both read the task before it is assigned again.
pub async fn a_claim_at_the_version_from_before_a_reassignment_is_refused<S: Store>(s: &S) {
    addressed(s, "t1", Some("pc")).await;
    assert!(s.assign_task("t1", Some("box"), 0, 100).await.unwrap());
    let assigned = s.get_task("t1").await.unwrap();
    for who in ["pc/alice", "box/w3"] {
        let late = s.claim_task_leased("t1", who, 0, 101, 30).await;
        assert!(!late.unwrap(), "{who}");
    }
    let hers = s.claim_task_leased("t1", "pc/alice", 1, 101, 30).await;
    assert_refused(hers, "not_for_you", "t1 is for box, not pc/alice");
    assert_eq!(s.get_task("t1").await.unwrap(), assigned);
    let theirs = s.claim_task_leased("t1", "box/w3", 1, 101, 30).await;
    assert!(theirs.unwrap());

    addressed(s, "t2", Some("pc")).await;
    assert!(s.assign_task("t2", None, 0, 100).await.unwrap());
    for (version, wins) in [(0, false), (1, true)] {
        let claim = s.claim_task_leased("t2", "lab/x", version, 101, 30).await;
        assert_eq!(claim.unwrap(), wins, "at version {version}");
    }
}

/// The claim ends at 130.
pub async fn a_claim_can_be_reassigned_from_the_second_it_ends<S: Store>(s: &S) {
    for (now, ended) in [(129, false), (130, true), (131, true)] {
        let id = format!("t{now}");
        addressed(s, &id, Some("pc")).await;
        let claim = s.claim_task_leased(&id, "pc/alice", 0, 100, 30).await;
        assert!(claim.unwrap());
        let mut expected = s.get_task(&id).await.unwrap().unwrap();
        let assigned = s.assign_task(&id, Some("box"), 1, now).await;
        assert_eq!(assigned.unwrap(), ended, "at {now}");
        if ended {
            expected.state = "open".into();
            expected.owner = None;
            expected.version = 2;
            expected.lease_until = None;
            expected.assignee = Some("box".into());
            expected.updated_at = Some(now);
        }
        let stored = s.get_task(&id).await.unwrap();
        assert_eq!(stored, Some(expected), "at {now}");
    }
}

/// Her clock may be behind, so her calls carry a time at which her claim was live.
pub async fn a_reassignment_fences_the_old_holder<S: Store>(s: &S) {
    addressed(s, "t1", Some("pc")).await;
    let alice = "pc/alice";
    assert!(s.claim_task_leased("t1", alice, 0, 100, 30).await.unwrap());
    assert!(s.assign_task("t1", Some("pc"), 1, 130).await.unwrap());
    let refuse = async || {
        let before = s.get_task("t1").await.unwrap();
        let late = note("late", 1, "x");
        for late in [
            s.renew_lease("t1", alice, 1, 120, 30).await,
            s.release_task("t1", alice, 1, 120).await,
            s.finish_task("t1", alice, 1, 120, "done").await,
            s.insert_note_fenced(&late, "t1", alice, 1, 120).await,
            s.reclaim_expired("t1", alice, 1, 140, 30).await,
        ] {
            assert!(!late.unwrap());
        }
        assert_eq!(s.get_task("t1").await.unwrap(), before);
    };
    refuse().await;
    assert!(s.claim_task_leased("t1", alice, 2, 110, 30).await.unwrap());
    refuse().await;
    assert_eq!(s.count_notes().await.unwrap(), 0);
}

pub async fn a_reassignment_that_does_not_fit_changes_nothing<S: Store>(s: &S) {
    for id in ["open", "held", "lapsed", "done", "failed"] {
        addressed(s, id, Some("pc")).await;
    }
    for (id, ttl) in [("held", 900), ("lapsed", 30), ("done", 30), ("failed", 30)] {
        assert!(s.claim_task_leased(id, "pc", 0, 100, ttl).await.unwrap());
    }
    for id in ["done", "failed"] {
        assert!(s.finish_task(id, "pc", 1, 110, id).await.unwrap());
    }
    let before = s.list_tasks(None).await.unwrap();
    for (id, version) in [
        ("open", -1),
        ("open", 1),
        ("held", 1),
        ("lapsed", 0),
        ("lapsed", 2),
        ("done", 1),
        ("failed", 1),
        ("missing", 0),
    ] {
        for assignee in [Some("box"), Some("pc"), None] {
            let got = s.assign_task(id, assignee, version, 200).await;
            assert!(!got.unwrap(), "{id} at {version} to {assignee:?}");
        }
    }
    assert_eq!(s.list_tasks(None).await.unwrap(), before);
}

/// The rule is that of a new task. It counts bytes: `é` has two.
pub async fn a_new_assignee_that_is_no_name_is_refused_and_changes_nothing<S: Store>(s: &S) {
    addressed(s, "t1", Some("pc")).await;
    let longest = "é".repeat(100);
    let too_long = format!("{longest}a");
    assert_eq!((longest.len(), too_long.len()), (200, 201));
    let before = s.get_task("t1").await.unwrap();
    for bad in [
        "a\0b", "\0", "", "a b", "a\n", "/", "/a", "a/", "a//b", &too_long,
    ] {
        for (id, version) in [("t1", 0), ("t1", 1), ("missing", 0)] {
            let got = s.assign_task(id, Some(bad), version, 100).await;
            assert_invalid(got, "`assignee`");
        }
    }
    assert_eq!(s.get_task("t1").await.unwrap(), before);
    for (version, good) in (0..).zip([longest.as_str(), "a", "a/b/c"]) {
        let got = s.assign_task("t1", Some(good), version, 100).await;
        assert!(got.unwrap(), "{good}");
        let stored = s.get_task("t1").await.unwrap().unwrap();
        assert_eq!(stored.assignee.as_deref(), Some(good));
    }
}
