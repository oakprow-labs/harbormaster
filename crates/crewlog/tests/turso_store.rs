mod common;

use crewlog::{Note, Snapshot, Store, Task, TursoStore};

async fn store() -> TursoStore {
    let s = TursoStore::open(":memory:").await.unwrap();
    s.migrate().await.unwrap();
    s
}

macro_rules! contract {
    ($($name:ident),* $(,)?) => {$(
        #[tokio::test]
        async fn $name() {
            common::$name(&store().await).await;
        }
    )*};
}

contract!(
    migrate_twice_is_harmless,
    duplicate_note_insert_keeps_one,
    get_note_round_trips,
    search_finds_keyword_oldest_first,
    new_task_is_open_and_unowned,
    claim_follows_the_version,
    claim_of_unknown_task_is_false,
    a_leased_claim_sets_the_expiry,
    a_held_task_cannot_be_claimed_and_nothing_changes,
    renew_lease_extends_only_the_owners_live_lease,
    a_lease_expires_exactly_at_its_end,
    a_wrong_version_neither_renews_nor_reclaims,
    an_old_holder_with_the_same_name_cannot_renew,
    an_abandoned_claim_can_be_taken_over_when_the_default_ends,
    a_lease_longer_than_the_limit_is_refused_and_changes_nothing,
    an_open_task_cannot_be_reclaimed,
    a_negative_ttl_on_renew_leaves_an_already_expired_lease,
    a_negative_ttl_on_reclaim_gives_an_expired_lease,
    concurrent_claims_have_one_winner,
    keyword_search_is_literal,
    keyword_search_ignores_case,
    pattern_search_uses_like_wildcards,
    pattern_search_can_escape_with_backslash,
    list_tasks_orders_by_id_and_filters_by_state,
    recent_notes_are_newest_first_and_filter_by_author_and_kind,
    recent_notes_cut_a_long_author_and_kind,
    recent_notes_limit_defaults_to_20_and_is_at_most_200,
    recent_notes_of_one_second_are_in_the_byte_order_of_their_ids,
    a_listed_note_has_the_start_of_its_body_and_its_length,
    a_filter_with_u0000_is_refused,
    finish_needs_the_live_claim_at_its_version,
    a_failed_task_stays_failed,
    finish_rejects_an_unknown_outcome,
    release_reopens_the_task_and_fences_the_old_holder,
    a_done_task_cannot_be_released,
    a_finished_task_cannot_be_claimed_again,
    a_fenced_note_needs_the_live_claim_at_its_version,
    a_fenced_note_is_refused_after_takeover_release_or_finish,
    a_fenced_note_retry_is_idempotent,
    a_new_task_is_made_and_changed_at_the_time_given,
    a_task_changes_at_every_step_but_a_renewal,
    a_refused_call_or_a_note_leaves_the_task_unchanged,
    a_note_keeps_the_time_it_was_first_received,
    a_note_under_a_claim_keeps_its_task_and_time,
    text_with_a_zero_byte_is_refused_and_changes_nothing,
    an_id_of_1024_bytes_is_stored_and_1025_is_refused,
    a_created_task_keeps_every_field_and_lists_without_its_brief,
    repeating_a_create_changes_nothing,
    a_create_that_differs_already_exists_and_changes_nothing,
    a_brief_and_names_are_stored_up_to_their_limit,
    a_new_task_with_bad_text_is_refused_and_changes_nothing,
    a_note_on_a_task_needs_no_claim_and_keeps_its_task_and_time,
    a_note_on_a_task_that_does_not_exist_is_refused_and_not_written,
    a_repeated_note_on_a_task_changes_nothing,
    a_tasks_notes_are_listed_oldest_first_and_no_others,
    after_a_takeover_the_new_holder_lists_what_the_crashed_one_wrote,
    a_task_goes_only_to_whom_it_is_for,
    a_task_for_nobody_goes_to_anyone,
    a_task_whose_claim_ends_still_waits_for_whom_it_is_for,
    a_task_given_back_is_still_for_the_same_name,
    a_holder_that_the_task_is_not_for_can_go_on_until_its_claim_ends,
    a_claim_that_nobody_could_win_is_false_and_not_a_refusal,
    a_refusal_shows_an_odd_or_long_name_in_quotes_or_cut,
    assigning_an_open_task_changes_whom_it_is_for,
    a_claim_at_the_version_from_before_a_reassignment_is_refused,
    a_claim_can_be_reassigned_from_the_second_it_ends,
    a_reassignment_fences_the_old_holder,
    a_reassignment_that_does_not_fit_changes_nothing,
    a_new_assignee_that_is_no_name_is_refused_and_changes_nothing,
);

#[tokio::test]
async fn data_survives_reopening() {
    let path = std::env::temp_dir().join(format!("crewlog-reopen-{}", std::process::id()));
    let p = path.to_str().unwrap();
    {
        let s = TursoStore::open(p).await.unwrap();
        s.migrate().await.unwrap();
        s.insert_note(&common::note("n1", 1, "kept"), 0)
            .await
            .unwrap();
    }
    let s = TursoStore::open(p).await.unwrap();
    s.migrate().await.unwrap();
    assert_eq!(s.count_notes().await.unwrap(), 1);
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn a_stored_claim_with_no_lease_is_freed_only_by_its_owner() {
    let path = std::env::temp_dir().join(format!("crewlog-no-lease-{}", std::process::id()));
    let p = path.to_str().unwrap();
    TursoStore::open(p).await.unwrap().migrate().await.unwrap();
    {
        let db = turso::Builder::new_local(p).build().await.unwrap();
        let old = db.connect().unwrap();
        old.execute(common::CLAIMS_WITH_NO_LEASE, ()).await.unwrap();
    }
    let s = TursoStore::open(p).await.unwrap();
    common::a_stored_claim_with_no_lease_is_freed_only_by_its_owner(&s).await;
    for suffix in ["", "-wal"] {
        let _ = std::fs::remove_file(format!("{p}{suffix}"));
    }
}

/// Turso accepted these before they were refused, so the rows are written by hand.
#[tokio::test]
async fn rows_stored_before_the_text_rules_can_still_be_read_and_ended() {
    let path = std::env::temp_dir().join(format!("crewlog-old-text-{}", std::process::id()));
    let p = path.to_str().unwrap();
    TursoStore::open(p).await.unwrap().migrate().await.unwrap();
    let id = "i".repeat(2000);
    let released = "r".repeat(2000);
    let owner = "an\0n";
    {
        let db = turso::Builder::new_local(p).build().await.unwrap();
        let old = db.connect().unwrap();
        for task in [&id, &released] {
            old.execute(
                "INSERT INTO tasks (id, title, state, owner, version, lease_until)
                 VALUES (?1, 'x', 'claimed', ?2, 1, 100)",
                [task.as_str(), owner],
            )
            .await
            .unwrap();
        }
    }
    let s = TursoStore::open(p).await.unwrap();
    let stored = s.get_task(&id).await.unwrap().unwrap();
    assert_eq!(stored.owner.as_deref(), Some(owner));
    assert!(s.renew_lease(&id, owner, 1, 10, 100).await.unwrap());
    let fenced = common::note("fenced", 15, "under an old claim");
    assert!(
        s.insert_note_fenced(&fenced, &id, owner, 1, 15)
            .await
            .unwrap()
    );
    assert!(s.finish_task(&id, owner, 1, 20, "done").await.unwrap());
    assert!(s.release_task(&released, owner, 1, 20).await.unwrap());
    for suffix in ["", "-wal"] {
        let _ = std::fs::remove_file(format!("{p}{suffix}"));
    }
}

/// Turso's `substr` ends a text at U+0000, so the start of a listed note is not cut in SQL.
#[tokio::test]
async fn a_listed_note_keeps_what_follows_a_zero_byte() {
    let s = store().await;
    let mut board = Snapshot::default();
    board.notes.push(Note::new("nul", 1, "ann", "k", "a\0b"));
    s.restore(&board, 10).await.unwrap();
    let got = s.list_recent_notes(&Default::default()).await.unwrap();
    assert_eq!((got[0].body_start.as_str(), got[0].body_bytes), ("a\0b", 3));
}

/// Old rows may hold U+0000, and a keyword is still looked for in the whole body
/// (ADR 0060). A pattern sees such a body only up to that character.
#[tokio::test]
async fn search_finds_notes_whose_body_holds_a_zero_byte() {
    let s = store().await;
    let mut board = Snapshot::default();
    board.notes.extend([
        Note::new("nul", 1, "ann", "k", "a\0b"),
        Note::new("plain", 2, "ann", "k", "ab"),
        Note::new("cat", 3, "ann", "k", "cat"),
    ]);
    s.restore(&board, 10).await.unwrap();
    let ids = |found: Vec<Note>| found.into_iter().map(|n| n.id).collect::<Vec<_>>();
    assert_eq!(ids(s.search_notes("b").await.unwrap()), ["nul", "plain"]);
    assert_eq!(ids(s.search_notes("a\0b").await.unwrap()), ["nul"]);
    assert_eq!(
        ids(s.search_notes("").await.unwrap()),
        ["nul", "plain", "cat"]
    );
    assert_eq!(ids(s.search_notes_pattern("a").await.unwrap()), ["nul"]);
    assert_eq!(ids(s.search_notes_pattern("a%b").await.unwrap()), ["plain"]);
    assert_eq!(
        ids(s.search_notes_pattern("%").await.unwrap()),
        ["nul", "plain", "cat"]
    );
}

/// Turso's LIKE refuses a pattern over 50,000 bytes, but a search takes any keyword.
#[tokio::test]
async fn a_keyword_longer_than_tursos_like_limit_is_still_found() {
    let s = store().await;
    for (id, body) in [
        ("long", "A".repeat(50_001)),
        ("slashes", "\\".repeat(25_001)),
    ] {
        s.insert_note(&common::note(id, 1, &body), 0).await.unwrap();
        let found = s.search_notes(&body.to_lowercase()).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, id);
    }
}

/// Turso folds ASCII letters only (ADR 0050).
#[tokio::test]
async fn search_folds_ascii_case_only() {
    let s = store().await;
    s.insert_note(&common::note("a", 1, "ÄRGER"), 0)
        .await
        .unwrap();
    s.insert_note(&common::note("b", 2, "ärger"), 0)
        .await
        .unwrap();
    for (found, id) in [
        (s.search_notes("Ärger").await.unwrap(), "a"),
        (s.search_notes("äRGER").await.unwrap(), "b"),
        (s.search_notes_pattern("äRG%").await.unwrap(), "b"),
    ] {
        let ids: Vec<_> = found.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, [id]);
    }
}

/// A pattern search orders notes of one second by id, as a keyword search does.
#[tokio::test]
async fn pattern_search_orders_notes_of_one_second_by_id() {
    let s = store().await;
    for id in ["c", "a", "b"] {
        s.insert_note(&common::note(id, 7, "deploy web"), 0)
            .await
            .unwrap();
    }
    let ids = |found: Vec<Note>| found.into_iter().map(|n| n.id).collect::<Vec<_>>();
    assert_eq!(
        ids(s.search_notes_pattern("deploy%").await.unwrap()),
        ["a", "b", "c"]
    );
}

/// A keyword search orders notes of one second by id, as a pattern search does.
#[tokio::test]
async fn keyword_search_orders_notes_of_one_second_by_id() {
    let s = store().await;
    for id in ["c", "a", "b"] {
        s.insert_note(&common::note(id, 7, "deploy web"), 0)
            .await
            .unwrap();
    }
    let ids = |found: Vec<Note>| found.into_iter().map(|n| n.id).collect::<Vec<_>>();
    assert_eq!(
        ids(s.search_notes("deploy").await.unwrap()),
        ["a", "b", "c"]
    );
}

/// A restored task may keep an empty repo from an older build, and it is still a repo.
#[tokio::test]
async fn a_repo_whose_name_is_empty_is_still_listed() {
    let s = store().await;
    let mut task = Task::new("t", "x");
    task.repo = Some(String::new());
    let mut board = Snapshot::default();
    board.tasks.push(task);
    s.restore(&board, 10).await.unwrap();
    let repos = s.list_repos(10).await.unwrap();
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0].repo, "");
    assert_eq!(repos[0].claimed, 0);
}

/// An empty repo is still a repo, and its unfinished task is still listed.
#[tokio::test]
async fn a_task_whose_repo_is_empty_is_still_listed() {
    let s = store().await;
    let mut task = Task::new("t", "x");
    task.repo = Some(String::new());
    let mut board = Snapshot::default();
    board.tasks.push(task);
    s.restore(&board, 10).await.unwrap();
    let ids = |tasks: Vec<Task>| tasks.into_iter().map(|t| t.id).collect::<Vec<_>>();
    assert_eq!(ids(s.list_tasks(None).await.unwrap()), ["t"]);
    assert_eq!(ids(s.list_tasks(Some("open")).await.unwrap()), ["t"]);
}

/// A note is read by its exact id, not as a pattern.
#[tokio::test]
async fn a_note_is_read_by_its_exact_id() {
    let s = store().await;
    s.insert_note(&common::note("N", 1, "x"), 0).await.unwrap();
    for id in ["n", "N%", "N_"] {
        assert_eq!(s.get_note(id).await.unwrap(), None, "{id}");
    }
    assert!(s.get_note("N").await.unwrap().is_some());
}

/// A fenced note matches its task and owner exactly, not as a pattern.
#[tokio::test]
async fn a_fenced_note_needs_the_exact_task_and_owner() {
    let s = store().await;
    s.insert_task("T", "x", 0).await.unwrap();
    assert!(s.claim_task_leased("T", "Ann", 0, 100, 30).await.unwrap());
    let n = common::note("n", 1, "x");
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

async fn old_claim_store(tag: &str, lease: &str) -> (String, TursoStore) {
    let path = std::env::temp_dir().join(format!("crewlog-{tag}-{}.db", std::process::id()));
    let p = path.to_str().unwrap().to_owned();
    TursoStore::open(&p).await.unwrap().migrate().await.unwrap();
    {
        let db = turso::Builder::new_local(&p).build().await.unwrap();
        let old = db.connect().unwrap();
        old.execute(
            &format!(
                "INSERT INTO tasks (id, title, state, owner, version, lease_until)
                 VALUES ('old', 'x', 'claimed', 'ann', 1, {lease})"
            ),
            (),
        )
        .await
        .unwrap();
    }
    let s = TursoStore::open(&p).await.unwrap();
    (p, s)
}

fn cleanup_db(p: &str) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{p}{suffix}"));
    }
}

/// An old claim without a lease can still be noted by its owner.
#[tokio::test]
async fn an_old_claim_without_a_lease_accepts_a_fenced_note() {
    let (p, s) = old_claim_store("old-fenced", "NULL").await;
    let n = common::note("n", 1, "x");
    let written = s.insert_note_fenced(&n, "old", "ann", 1, 100).await;
    assert!(written.unwrap());
    let stored = s.get_note("n").await.unwrap().unwrap();
    assert_eq!(
        (stored.task.as_deref(), stored.received_at),
        (Some("old"), Some(100))
    );
    cleanup_db(&p);
}

/// An old claim without a lease can still be failed by its owner.
#[tokio::test]
async fn an_old_claim_without_a_lease_can_fail() {
    let (p, s) = old_claim_store("old-fail", "NULL").await;
    let failed = s.finish_task("old", "ann", 1, 100, "failed").await;
    assert!(failed.unwrap());
    let t = s.get_task("old").await.unwrap().unwrap();
    assert_eq!(
        (t.state.as_str(), t.owner.as_deref(), t.lease_until),
        ("failed", Some("ann"), None)
    );
    cleanup_db(&p);
}

/// A failed finish clears the lease like any other end.
#[tokio::test]
async fn a_failed_finish_clears_the_lease() {
    let s = store().await;
    s.insert_task("t", "x", 0).await.unwrap();
    assert!(s.claim_task_leased("t", "ann", 0, 100, 30).await.unwrap());
    assert!(s.finish_task("t", "ann", 1, 110, "failed").await.unwrap());
    let t = s.get_task("t").await.unwrap().unwrap();
    assert_eq!(
        (
            t.state.as_str(),
            t.owner.as_deref(),
            t.lease_until,
            t.updated_at
        ),
        ("failed", Some("ann"), None, Some(110))
    );
}

/// Turso panics on some damaged files; opening one must be an error, not a crash.
#[tokio::test]
async fn opening_a_damaged_file_is_an_error_not_a_panic() {
    let path = std::env::temp_dir().join(format!("crewlog-damaged-{}", std::process::id()));
    let p = path.to_str().unwrap();
    // What a start cut off before Turso counted the first page left behind.
    let mut page = vec![0; 4096];
    page[..16].copy_from_slice(b"SQLite format 3\0");
    page[16..24].copy_from_slice(&[16, 0, 255, 255, 0, 64, 32, 32]);
    page[27] = 1;
    page[100] = 13;
    page[105] = 16;
    std::fs::write(p, page).unwrap();
    let opened = TursoStore::open(p).await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{p}{suffix}"));
    }
    let _ = std::fs::remove_file(path.with_extension("db-log"));
    let said = match opened {
        Ok(_) => panic!("the damaged file was opened"),
        Err(crewlog::Error::Backend(said)) => said,
        Err(other) => panic!("expected a backend error, got {other}"),
    };
    assert!(said.contains(&format!("cannot open {p}: ")), "{said}");
}
