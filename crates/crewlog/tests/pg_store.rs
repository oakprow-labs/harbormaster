mod common;

use std::sync::atomic::{AtomicU32, Ordering};

use crewlog::{PgStore, Store};
use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{AssertSqlSafe, ConnectOptions, Connection, Executor};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Each test gets its own schema so tests never see each other's rows.
/// Without `HARBORMASTER_TEST_PG_URL` the tests pass quietly, unless
/// `HARBORMASTER_REQUIRE_PG` is set (CI sets it), when they fail.
fn url_and_schema() -> Option<(String, String)> {
    let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
        return None;
    };
    let schema = format!(
        "t_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    );
    Some((url, schema))
}

async fn store() -> Option<PgStore> {
    store_and_schema().await.map(|(s, _, _)| s)
}

async fn store_and_schema() -> Option<(PgStore, String, String)> {
    let (url, schema) = url_and_schema()?;
    let s = PgStore::open_in_schema(&url, &schema).await.unwrap();
    s.migrate().await.unwrap();
    Some((s, url, schema))
}

/// The whole contract, on a plain store and on one that holds the database.
macro_rules! contract {
    ($($name:ident),* $(,)?) => {
        $(
            #[tokio::test]
            async fn $name() {
                if let Some(s) = store().await {
                    common::$name(&s).await;
                }
            }
        )*

        mod while_holding {
            use super::*;

            $(
                #[tokio::test]
                async fn $name() {
                    if let Some(s) = store().await {
                        s.hold().await.unwrap();
                        common::$name(&s).await;
                    }
                }
            )*
        }
    };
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
    pattern_search_orders_notes_of_one_second_by_id,
    keyword_search_orders_notes_of_one_second_by_id,
    a_note_is_read_by_its_exact_id,
    a_fenced_note_needs_the_exact_task_and_owner,
    pattern_search_uses_like_wildcards,
    pattern_search_can_escape_with_backslash,
    list_tasks_orders_by_id_and_filters_by_state,
    recent_notes_are_newest_first_and_filter_by_author_and_kind,
    recent_notes_cut_a_long_author_and_kind,
    recent_notes_limit_defaults_to_20_and_is_at_most_200,
    last_notes_are_one_per_task_newest_first,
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
async fn a_stored_claim_with_no_lease_is_freed_only_by_its_owner() {
    let Some((url, schema)) = url_and_schema() else {
        return;
    };
    let s = PgStore::open_in_schema(&url, &schema).await.unwrap();
    s.migrate().await.unwrap();
    let options: PgConnectOptions = url.parse().unwrap();
    let in_schema = options.options([("search_path", &schema)]);
    let mut old: PgConnection = in_schema.connect().await.unwrap();
    old.execute(common::CLAIMS_WITH_NO_LEASE).await.unwrap();
    common::a_stored_claim_with_no_lease_is_freed_only_by_its_owner(&s).await;
}

/// Unlike Turso, Postgres folds letters outside ASCII, by the database's locale
/// (ADR 0050). CI and `scripts/pg-local.sh` use UTF-8 locales that do.
#[tokio::test]
async fn search_folds_non_ascii_case() {
    if let Some(s) = store().await {
        s.insert_note(&common::note("a", 1, "ÄRGER"), 0)
            .await
            .unwrap();
        s.insert_note(&common::note("b", 2, "ärger"), 0)
            .await
            .unwrap();
        for found in [
            s.search_notes("Ärger").await.unwrap(),
            s.search_notes_pattern("äRG%").await.unwrap(),
        ] {
            let ids: Vec<_> = found.iter().map(|n| n.id.as_str()).collect();
            assert_eq!(ids, ["a", "b"]);
        }
    }
}

/// No operation leaves a lease on an open task, so the row is changed by hand.
#[tokio::test]
async fn a_claim_replaces_a_lease_left_on_an_open_task() {
    if let Some((s, url, schema)) = store_and_schema().await {
        s.insert_task("t1", "x", 0).await.unwrap();
        let mut raw = PgConnection::connect(&url).await.unwrap();
        sqlx::query(AssertSqlSafe(format!(
            "UPDATE {schema}.tasks SET lease_until = 130 WHERE id = 't1'"
        )))
        .execute(&mut raw)
        .await
        .unwrap();
        let before = s.get_task("t1").await.unwrap().unwrap();
        assert_eq!(before.lease_until, Some(130));
        assert!(s.claim_task_leased("t1", "bob", 0, 100, 60).await.unwrap());
        let after = s.get_task("t1").await.unwrap().unwrap();
        assert_eq!(after.lease_until, Some(160));
    }
}
