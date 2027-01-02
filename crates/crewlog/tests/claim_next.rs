//! `claim_next_task` picks the first ready task and claims it, or takes it over. Each test
//! runs on every database in `place`.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewlog::{
    Db, Error, Link, MAX_LEASE_SECS, NewTask, NextFilter, NextTask, RepoLimit, Snapshot, Store,
    Task,
};
use sqlx::Connection;
use tokio::sync::Barrier;
use tokio::task::JoinSet;
use tokio::time::timeout;

mod place;

use place::Place;

fn only(repo: Option<&str>) -> NextFilter {
    let mut filter = NextFilter::default();
    filter.repo = repo.map(str::to_owned);
    filter
}

fn opt_str(value: Option<&str>) -> String {
    match value {
        Some(text) => format!("'{text}'"),
        None => "NULL".into(),
    }
}

fn opt_int(value: Option<i64>) -> String {
    match value {
        Some(n) => n.to_string(),
        None => "NULL".into(),
    }
}

/// Puts a task row straight into the tables, with every field these tests choose.
#[allow(clippy::too_many_arguments)]
async fn put_task(
    place: &Place,
    id: &str,
    state: &str,
    owner: Option<&str>,
    version: i64,
    lease_until: Option<i64>,
    repo: Option<&str>,
    assignee: Option<&str>,
    updated_at: Option<i64>,
) {
    let sql = format!(
        "INSERT INTO tasks (id, title, state, owner, version, lease_until, repo, assignee,
         updated_at) VALUES ('{id}', 'x', '{state}', {}, {version}, {}, {}, {}, {})",
        opt_str(owner),
        opt_int(lease_until),
        opt_str(repo),
        opt_str(assignee),
        opt_int(updated_at)
    );
    place.sql(&[sql]).await;
}

async fn put_link(place: &Place, task: &str, blocker: &str) {
    place
        .sql(&[format!(
            "INSERT INTO task_blockers (task, blocker) VALUES ('{task}', '{blocker}')"
        )])
        .await;
}

async fn clear(place: &Place) {
    let statements = [
        "DELETE FROM task_blockers",
        "DELETE FROM tasks",
        "DELETE FROM repo_limits",
        "DELETE FROM task_ends",
        "DELETE FROM failures",
        "DELETE FROM failure_events",
        "DELETE FROM lessons",
        "DELETE FROM notes",
    ];
    place.sql(&statements.map(str::to_owned)).await;
}

async fn pick(s: &Db, owner: &str, filter: &NextFilter, now: i64, ttl: i64) -> Option<NextTask> {
    s.claim_next_task(owner, filter, now, ttl).await.unwrap()
}

async fn eight_stores(place: &Place) -> Vec<Arc<Db>> {
    let mut stores = Vec::new();
    for _ in 0..8 {
        stores.push(Arc::new(place.unmigrated().await));
    }
    stores[0].migrate().await.unwrap();
    stores
}

fn lock_busy(place: &Place) -> u32 {
    match place {
        Place::Postgres { .. } => 1,
        Place::Turso { .. } => 8,
    }
}

async fn claim_retry(
    s: &Db,
    owner: &str,
    filter: &NextFilter,
    now: i64,
    ttl: i64,
    lock_busy: u32,
) -> Option<NextTask> {
    loop {
        match s.claim_next_task(owner, filter, now, ttl).await {
            Ok(answer) => return answer,
            Err(Error::Busy { attempts }) if attempts == lock_busy => {}
            Err(e) => panic!("claim_next_task({owner}) failed: {e:?}"),
        }
    }
}

async fn race_owners(
    stores: &[Arc<Db>],
    owners: &[&str],
    filter: &NextFilter,
    now: i64,
    ttl: i64,
    lock_busy: u32,
) -> Vec<(String, Option<NextTask>)> {
    let start = Arc::new(Barrier::new(owners.len()));
    let mut set = JoinSet::new();
    for (s, owner) in stores.iter().zip(owners) {
        let (start, s) = (Arc::clone(&start), Arc::clone(s));
        let (owner, filter) = (owner.to_string(), filter.clone());
        set.spawn(async move {
            start.wait().await;
            let got = claim_retry(&s, &owner, &filter, now, ttl, lock_busy).await;
            (owner, got)
        });
    }
    let joined = timeout(Duration::from_secs(60), async {
        let mut out = Vec::new();
        while let Some(r) = set.join_next().await {
            out.push(r.unwrap());
        }
        out
    })
    .await;
    match joined {
        Ok(out) => out,
        Err(_) => {
            set.abort_all();
            panic!("the callers did not finish in time");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_callers_at_once_get_distinct_tasks_or_none() {
    const OWNERS: [&str; 8] = ["w0", "w1", "w2", "w3", "w4", "w5", "w6", "w7"];
    for place in Place::all("many_callers") {
        let stores = eight_stores(&place).await;
        let busy = lock_busy(&place);
        let filter = NextFilter::default();
        for round in 0..12 {
            let ready = [12usize, 8, 5][round % 3];
            for i in 0..ready {
                stores[0]
                    .insert_task(&format!("r{round}-t{i}"), "x", 1000)
                    .await
                    .unwrap();
            }
            let results = race_owners(&stores, &OWNERS, &filter, 1000, 900, busy).await;
            let got: Vec<_> = results
                .iter()
                .filter_map(|(owner, next)| next.as_ref().map(|n| (owner, n)))
                .collect();
            assert_eq!(
                got.len(),
                ready.min(OWNERS.len()),
                "{} round {round}",
                place.name()
            );
            let ids: HashSet<&str> = got.iter().map(|(_, n)| n.task.id.as_str()).collect();
            assert_eq!(ids.len(), got.len(), "{} round {round}", place.name());
            for (owner, next) in &got {
                assert!(!next.taken_over, "{} round {round}", place.name());
                assert_eq!(next.task.owner.as_deref(), Some(owner.as_str()));
                assert_eq!(next.task.state, "claimed");
                assert_eq!(next.task.version, 1);
                assert_eq!(next.task.lease_until, Some(1900));
                assert_eq!(next.task.updated_at, Some(1000));
            }
            place
                .sql(&[
                    "DELETE FROM task_blockers".into(),
                    "DELETE FROM tasks".into(),
                ])
                .await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_limit_holds_when_callers_ask_at_once() {
    const OWNERS: [&str; 8] = ["w0", "w1", "w2", "w3", "w4", "w5", "w6", "w7"];
    for place in Place::all("limit_race") {
        let stores = eight_stores(&place).await;
        let busy = lock_busy(&place);
        stores[0].set_repo_limit("web", Some(3)).await.unwrap();
        for (i, owner) in OWNERS.iter().enumerate() {
            let mut new = NewTask::new(format!("t{i}"), "x", "lead");
            new.repo = Some("web".into());
            new.assignee = Some((*owner).into());
            stores[0].create_task(&new, 100).await.unwrap();
        }
        for (i, owner) in OWNERS.iter().take(3).enumerate() {
            assert!(
                stores[0]
                    .claim_task_leased(&format!("t{i}"), owner, 0, 100, 10)
                    .await
                    .unwrap()
            );
        }
        stores[0]
            .create_task(&NewTask::new("free", "x", "lead"), 100)
            .await
            .unwrap();
        let results = race_owners(&stores, &OWNERS, &NextFilter::default(), 200, 60, busy).await;
        let won: Vec<_> = results.iter().filter_map(|(_, r)| r.as_ref()).collect();
        assert_eq!(won.len(), 4, "{}: {results:?}", place.name());
        let ids: HashSet<_> = won.iter().map(|n| n.task.id.as_str()).collect();
        assert_eq!(ids.len(), 4, "{}", place.name());
        let web_ids: HashSet<_> = won
            .iter()
            .filter(|n| n.task.repo.as_deref() == Some("web"))
            .map(|n| n.task.id.as_str())
            .collect();
        assert_eq!(web_ids.len(), 3, "{}: {results:?}", place.name());
        assert_eq!(
            won.iter().filter(|n| n.task.id == "free").count(),
            1,
            "{}: {results:?}",
            place.name()
        );
        let repos = stores[0].list_repos(200).await.unwrap();
        let web = repos.iter().find(|r| r.repo == "web").unwrap();
        assert_eq!(web.claimed, 3, "{}", place.name());
    }
}

#[tokio::test]
async fn none_is_about_now_and_a_finish_makes_room() {
    for place in Place::all("none_now") {
        let s = place.store().await;
        s.set_repo_limit("web", Some(1)).await.unwrap();
        for (id, at) in [("a", 10), ("b", 11)] {
            let mut new = NewTask::new(id, "x", "lead");
            new.repo = Some("web".into());
            s.create_task(&new, at).await.unwrap();
        }
        let first = pick(&s, "ann", &NextFilter::default(), 100, 60)
            .await
            .unwrap();
        assert_eq!(first.task.id, "a", "{}", place.name());
        assert!(
            pick(&s, "ann", &NextFilter::default(), 100, 60)
                .await
                .is_none(),
            "{}",
            place.name()
        );
        assert!(
            s.finish_task(&first.task.id, "ann", first.task.version, 100, "done")
                .await
                .unwrap()
        );
        let second = pick(&s, "ann", &NextFilter::default(), 100, 60)
            .await
            .unwrap();
        assert_eq!(second.task.id, "b", "{}", place.name());
    }
}

async fn expect_pick(
    place: &Place,
    s: &Db,
    owner: &str,
    filter: &NextFilter,
    expected: Option<&str>,
    at: &str,
) -> Option<NextTask> {
    let got = pick(s, owner, filter, 100, 60).await;
    let id = got.as_ref().map(|n| n.task.id.as_str());
    assert_eq!(id, expected, "{}: {at}", place.name());
    clear(place).await;
    got
}

#[tokio::test]
async fn the_ready_rules_hold_at_their_boundaries() {
    for place in Place::all("ready_rules") {
        let s = place.store().await;

        // A lease ends at now, not one second later, and a claim without a lease never ends.
        put_task(
            &place,
            "eq",
            "claimed",
            Some("old"),
            1,
            Some(100),
            None,
            None,
            None,
        )
        .await;
        let got = expect_pick(
            &place,
            &s,
            "ann",
            &NextFilter::default(),
            Some("eq"),
            "lease == now",
        )
        .await;
        assert!(got.unwrap().taken_over);
        put_task(
            &place,
            "later",
            "claimed",
            Some("old"),
            1,
            Some(101),
            None,
            None,
            None,
        )
        .await;
        expect_pick(
            &place,
            &s,
            "ann",
            &NextFilter::default(),
            None,
            "lease > now",
        )
        .await;
        put_task(
            &place,
            "nolease",
            "claimed",
            Some("old"),
            1,
            None,
            None,
            None,
            None,
        )
        .await;
        expect_pick(&place, &s, "ann", &NextFilter::default(), None, "no lease").await;

        // A limit of 2 has room with one live claim, not with two; 0 pauses.
        for live in [1, 2] {
            clear(&place).await;
            s.set_repo_limit("lim", Some(2)).await.unwrap();
            for i in 0..live {
                put_task(
                    &place,
                    &format!("live{i}"),
                    "claimed",
                    Some("old"),
                    1,
                    Some(200),
                    Some("lim"),
                    None,
                    None,
                )
                .await;
            }
            put_task(
                &place,
                "open",
                "open",
                None,
                0,
                None,
                Some("lim"),
                None,
                None,
            )
            .await;
            let expected = if live == 1 { Some("open") } else { None };
            expect_pick(
                &place,
                &s,
                "ann",
                &NextFilter::default(),
                expected,
                &format!("{live} live of limit 2"),
            )
            .await;
        }
        // A claim whose lease ends at now no longer fills a place; one second later it does.
        for (lease, expected) in [(100, Some("open")), (101, None)] {
            clear(&place).await;
            s.set_repo_limit("lim", Some(1)).await.unwrap();
            put_task(
                &place,
                "ended",
                "claimed",
                Some("old"),
                1,
                Some(lease),
                Some("lim"),
                Some("other"),
                None,
            )
            .await;
            put_task(
                &place,
                "open",
                "open",
                None,
                0,
                None,
                Some("lim"),
                None,
                None,
            )
            .await;
            expect_pick(
                &place,
                &s,
                "ann",
                &NextFilter::default(),
                expected,
                &format!("repo limit with a lease ending at {lease}"),
            )
            .await;
        }
        clear(&place).await;
        s.set_repo_limit("paused", Some(0)).await.unwrap();
        put_task(
            &place,
            "open",
            "open",
            None,
            0,
            None,
            Some("paused"),
            None,
            None,
        )
        .await;
        expect_pick(&place, &s, "ann", &NextFilter::default(), None, "limit 0").await;

        // A live claim without a lease still fills a place.
        clear(&place).await;
        s.set_repo_limit("lim", Some(1)).await.unwrap();
        put_task(
            &place,
            "live",
            "claimed",
            Some("old"),
            1,
            None,
            Some("lim"),
            None,
            None,
        )
        .await;
        put_task(
            &place,
            "open",
            "open",
            None,
            0,
            None,
            Some("lim"),
            None,
            None,
        )
        .await;
        expect_pick(
            &place,
            &s,
            "ann",
            &NextFilter::default(),
            None,
            "live claim without lease fills limit",
        )
        .await;

        // A full repo does not keep out a task without a repo.
        clear(&place).await;
        s.set_repo_limit("full", Some(0)).await.unwrap();
        put_task(&place, "norepo", "open", None, 0, None, None, None, None).await;
        expect_pick(
            &place,
            &s,
            "ann",
            &NextFilter::default(),
            Some("norepo"),
            "repo-less beside a full repo",
        )
        .await;

        // A live claim in another repo does not fill this repo's limit.
        clear(&place).await;
        s.set_repo_limit("a", Some(1)).await.unwrap();
        s.set_repo_limit("b", Some(1)).await.unwrap();
        put_task(
            &place,
            "liveb",
            "claimed",
            Some("old"),
            1,
            Some(200),
            Some("b"),
            None,
            None,
        )
        .await;
        put_task(
            &place,
            "readya",
            "open",
            None,
            0,
            None,
            Some("a"),
            None,
            None,
        )
        .await;
        expect_pick(
            &place,
            &s,
            "ann",
            &NextFilter::default(),
            Some("readya"),
            "live claim in another repo",
        )
        .await;

        // The assignee fits pc, pc/alice, not pc2, and pc does not fit pc/alice.
        for (assignee, owner, expected) in [
            ("pc", "pc", Some("t")),
            ("pc", "pc/alice", Some("t")),
            ("pc", "pc2", None),
            ("pc/alice", "pc", None),
        ] {
            clear(&place).await;
            put_task(
                &place,
                "t",
                "open",
                None,
                0,
                None,
                None,
                Some(assignee),
                None,
            )
            .await;
            expect_pick(
                &place,
                &s,
                owner,
                &NextFilter::default(),
                expected,
                &format!("assignee {assignee}, owner {owner}"),
            )
            .await;
        }

        // Every state of a blocker other than done keeps the task waiting; a missing one too.
        let blocker_states: [(&str, Option<i64>, &str); 7] = [
            ("open", None, "open"),
            ("claimed", Some(200), "claimed live"),
            ("claimed", Some(100), "claimed ended"),
            ("failed", None, "failed"),
            ("cancelled", None, "cancelled"),
            ("done", None, "done"),
            ("missing", None, "missing"),
        ];
        for (state, lease, label) in blocker_states {
            clear(&place).await;
            if state != "missing" {
                put_task(
                    &place,
                    "b",
                    state,
                    None,
                    0,
                    lease,
                    None,
                    Some("other"),
                    None,
                )
                .await;
            }
            put_link(&place, "t", "b").await;
            put_task(&place, "t", "open", None, 0, None, None, None, None).await;
            let expected = if state == "done" { Some("t") } else { None };
            expect_pick(&place, &s, "ann", &NextFilter::default(), expected, label).await;
        }
        clear(&place).await;
        put_task(
            &place,
            "c",
            "open",
            None,
            0,
            None,
            None,
            Some("other"),
            None,
        )
        .await;
        put_task(
            &place,
            "b",
            "open",
            None,
            0,
            None,
            None,
            Some("other"),
            None,
        )
        .await;
        put_link(&place, "b", "c").await;
        put_link(&place, "t", "b").await;
        put_task(&place, "t", "open", None, 0, None, None, None, None).await;
        expect_pick(
            &place,
            &s,
            "ann",
            &NextFilter::default(),
            None,
            "waiting blocker",
        )
        .await;

        // Every state of the task itself.
        for (state, lease, expected, label) in [
            ("open", None, Some("t"), "task open"),
            ("claimed", Some(100), Some("t"), "task claimed ended"),
            ("claimed", Some(200), None, "task claimed live"),
            ("claimed", None, None, "task claimed no lease"),
            ("done", None, None, "task done"),
            ("failed", None, None, "task failed"),
            ("cancelled", None, None, "task cancelled"),
        ] {
            clear(&place).await;
            put_task(
                &place,
                "t",
                state,
                if state == "claimed" {
                    Some("old")
                } else {
                    None
                },
                1,
                lease,
                None,
                None,
                None,
            )
            .await;
            expect_pick(&place, &s, "ann", &NextFilter::default(), expected, label).await;
        }

        // A filter keeps only that exact repo; without it, repo-less tasks count too.
        clear(&place).await;
        put_task(&place, "norepo", "open", None, 0, None, None, None, None).await;
        expect_pick(
            &place,
            &s,
            "ann",
            &NextFilter::default(),
            Some("norepo"),
            "repo-less without filter",
        )
        .await;
        put_task(&place, "norepo", "open", None, 0, None, None, None, None).await;
        expect_pick(
            &place,
            &s,
            "ann",
            &only(Some("web")),
            None,
            "repo-less with filter",
        )
        .await;
        put_task(
            &place,
            "web-task",
            "open",
            None,
            0,
            None,
            Some("web"),
            None,
            None,
        )
        .await;
        expect_pick(
            &place,
            &s,
            "ann",
            &only(Some("web")),
            Some("web-task"),
            "matching repo filter",
        )
        .await;
        put_task(
            &place,
            "web-task",
            "open",
            None,
            0,
            None,
            Some("web2"),
            None,
            None,
        )
        .await;
        expect_pick(
            &place,
            &s,
            "ann",
            &only(Some("web")),
            None,
            "repo prefix filter",
        )
        .await;
        put_task(
            &place,
            "web-task",
            "open",
            None,
            0,
            None,
            Some("web"),
            None,
            None,
        )
        .await;
        expect_pick(
            &place,
            &s,
            "ann",
            &only(Some("other")),
            None,
            "other repo filter",
        )
        .await;
        put_task(
            &place,
            "web-task",
            "open",
            None,
            0,
            None,
            Some("web"),
            None,
            None,
        )
        .await;
        expect_pick(
            &place,
            &s,
            "ann",
            &NextFilter::default(),
            Some("web-task"),
            "no repo filter",
        )
        .await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn order_case(
    place: &Place,
    foreign_id: &str,
    foreign_assignee: &str,
    foreign_updated: Option<i64>,
    a: (&str, Option<&str>, Option<i64>),
    b: (&str, Option<&str>, Option<i64>),
    expected: &str,
    at: &str,
) {
    let s = place.store().await;
    for repo in [None, Some("web")] {
        clear(place).await;
        put_task(
            place,
            foreign_id,
            "open",
            None,
            0,
            None,
            repo,
            Some(foreign_assignee),
            foreign_updated,
        )
        .await;
        for (id, assignee, updated) in [a, b] {
            put_task(place, id, "open", None, 0, None, repo, assignee, updated).await;
        }
        let got = pick(&s, "ann", &only(repo), 100, 60).await.unwrap();
        assert_eq!(got.task.id, expected, "{}: {at}, {repo:?}", place.name());
    }
}

#[tokio::test]
async fn order_prefers_a_task_for_the_owner_over_an_older_task_for_anyone() {
    for place in Place::all("order_assignee") {
        order_case(
            &place,
            "A",
            "other",
            None,
            ("z", Some("ann"), Some(20)),
            ("a", None, Some(10)),
            "z",
            "assignee before updated_at",
        )
        .await;
    }
}

#[tokio::test]
async fn order_ranks_every_assignee_that_fits_the_owner_alike() {
    for place in Place::all("order_fits") {
        let s = place.store().await;
        let cases = [
            ((Some("pc"), 20), (None, 10)),
            ((Some("pc"), 10), (Some("pc/alice"), 20)),
            ((Some("pc/alice"), 10), (Some("pc"), 20)),
        ];
        for (z, a) in cases {
            for repo in [None, Some("web")] {
                clear(&place).await;
                for (id, (assignee, updated)) in [("z", z), ("a", a)] {
                    let updated = Some(updated);
                    put_task(&place, id, "open", None, 0, None, repo, assignee, updated).await;
                }
                let got = pick(&s, "pc/alice", &only(repo), 100, 60).await.unwrap();
                assert_eq!(got.task.id, "z", "{}: {z:?} {a:?} {repo:?}", place.name());
            }
        }
    }
}

#[tokio::test]
async fn order_puts_null_updated_at_before_a_date() {
    for place in Place::all("order_null") {
        for date in [10, 0, -1, i64::MIN + 1] {
            order_case(
                &place,
                "A",
                "other",
                None,
                ("z", None, None),
                ("a", None, Some(date)),
                "z",
                &format!("NULL before the date {date}"),
            )
            .await;
        }
    }
}

#[tokio::test]
async fn order_prefers_the_older_updated_at_even_with_a_higher_id() {
    for place in Place::all("order_older") {
        order_case(
            &place,
            "A",
            "other",
            None,
            ("z", None, Some(10)),
            ("a", None, Some(20)),
            "z",
            "older before lower id",
        )
        .await;
    }
}

#[tokio::test]
async fn order_uses_the_bytes_of_the_id_when_updated_at_is_the_same() {
    for place in Place::all("order_id") {
        let (upper, lower) = (("B", None, Some(10)), ("a", None, Some(10)));
        for (first, second) in [(upper, lower), (lower, upper)] {
            order_case(
                &place,
                "A",
                "other",
                None,
                first,
                second,
                "B",
                "bytes of the id",
            )
            .await;
        }
    }
}

#[tokio::test]
async fn order_puts_open_tasks_and_ended_claims_in_one_list() {
    for place in Place::all("order_ended") {
        let s = place.store().await;
        let cases: [(&str, &str, i64, Option<i64>, &str); 3] = [
            // An older ended claim comes before a newer open task.
            ("claimed", "open", 10, Some(20), "z"),
            // An older open task comes before a newer ended claim.
            ("open", "claimed", 10, Some(20), "z"),
            // With the same updated_at, the bytes of the id decide across both states.
            ("claimed", "open", 10, Some(10), "a"),
        ];
        for (z_state, a_state, z_updated, a_updated, expected) in cases {
            clear(&place).await;
            put_task(
                &place,
                "z",
                z_state,
                if z_state == "claimed" {
                    Some("old")
                } else {
                    None
                },
                1,
                (z_state == "claimed").then_some(100),
                None,
                None,
                Some(z_updated),
            )
            .await;
            put_task(
                &place,
                "a",
                a_state,
                if a_state == "claimed" {
                    Some("old")
                } else {
                    None
                },
                1,
                (a_state == "claimed").then_some(100),
                None,
                None,
                a_updated,
            )
            .await;
            let got = pick(&s, "ann", &NextFilter::default(), 100, 60)
                .await
                .unwrap();
            assert_eq!(
                got.task.id,
                expected,
                "{}: {z_state} then {a_state}",
                place.name()
            );
        }
    }
}

#[allow(clippy::type_complexity)]
#[tokio::test]
async fn order_ignores_repo_when_it_orders_ready_tasks() {
    for place in Place::all("order_repo") {
        let s = place.store().await;
        let cases: [(
            (&str, Option<&str>, Option<&str>, Option<i64>),
            (&str, Option<&str>, Option<&str>, Option<i64>),
            &str,
            &str,
        ); 6] = [
            // A repo-less task still wins by updated_at against a repo task.
            (
                ("old", None, None, Some(10)),
                ("new", Some("web"), None, Some(20)),
                "old",
                "repo-less before repo by updated_at",
            ),
            // A repo task still wins by updated_at against a repo-less task.
            (
                ("old", Some("web"), None, Some(10)),
                ("new", None, None, Some(20)),
                "old",
                "repo before repo-less by updated_at",
            ),
            // An assignee still beats a repo-less task's missing repo.
            (
                ("z", None, Some("ann"), Some(20)),
                ("a", Some("web"), None, Some(10)),
                "z",
                "assignee before repo",
            ),
            // An assignee still beats a repo task's repo.
            (
                ("z", Some("web"), Some("ann"), Some(20)),
                ("a", None, None, Some(10)),
                "z",
                "assignee before repo-less",
            ),
            // Tasks of different repos share the updated_at order.
            (
                ("old", Some("web"), None, Some(10)),
                ("new", Some("api"), None, Some(20)),
                "old",
                "different repos by updated_at",
            ),
            // Tasks of different repos share the id order.
            (
                ("B", Some("web"), None, Some(10)),
                ("a", Some("api"), None, Some(10)),
                "B",
                "different repos by id",
            ),
        ];
        for (
            (a_id, a_repo, a_assignee, a_updated),
            (b_id, b_repo, b_assignee, b_updated),
            expected,
            label,
        ) in cases
        {
            clear(&place).await;
            put_task(
                &place, a_id, "open", None, 0, None, a_repo, a_assignee, a_updated,
            )
            .await;
            put_task(
                &place, b_id, "open", None, 0, None, b_repo, b_assignee, b_updated,
            )
            .await;
            let got = pick(&s, "ann", &NextFilter::default(), 100, 60)
                .await
                .unwrap();
            assert_eq!(got.task.id, expected, "{}: {label}", place.name());
        }
    }
}

#[tokio::test]
async fn a_released_task_is_not_given_again_while_another_one_is_ready() {
    for place in Place::all("released") {
        let s = place.store().await;
        s.create_task(&NewTask::new("a", "x", "lead"), 10)
            .await
            .unwrap();
        s.create_task(&NewTask::new("b", "x", "lead"), 20)
            .await
            .unwrap();
        let first = pick(&s, "ann", &NextFilter::default(), 100, 100)
            .await
            .unwrap();
        assert_eq!(first.task.id, "a", "{}", place.name());
        assert!(
            s.release_task("a", "ann", first.task.version, 150)
                .await
                .unwrap()
        );
        let second = pick(&s, "ann", &NextFilter::default(), 150, 60)
            .await
            .unwrap();
        assert_eq!(second.task.id, "b", "{}", place.name());
        let a = s.get_task("a").await.unwrap().unwrap();
        assert_eq!(a.state, "open", "{}", place.name());
    }
}

#[tokio::test]
async fn a_takeover_records_the_lapsed_claim_once_and_raises_the_version() {
    for place in Place::all("takeover") {
        let s = place.store().await;
        s.create_task(&NewTask::new("t", "x", "lead"), 0)
            .await
            .unwrap();
        assert!(s.claim_task_leased("t", "old", 0, 100, 50).await.unwrap());
        let got = pick(&s, "new", &NextFilter::default(), 150, 60)
            .await
            .unwrap();
        assert!(got.taken_over, "{}", place.name());
        assert_eq!(got.task.id, "t");
        assert_eq!(got.task.version, 2, "{}", place.name());
        assert_eq!(got.task.owner.as_deref(), Some("new"));
        assert_eq!(got.task.state, "claimed");
        assert_eq!(got.task.lease_until, Some(210));
        assert_eq!(got.task.updated_at, Some(150));
        let failures = s.list_failures().await.unwrap();
        let lapsed: Vec<_> = failures
            .iter()
            .filter(|f| f.task == "t" && f.kind == "lapsed")
            .collect();
        assert_eq!(lapsed.len(), 1, "{}", place.name());
        assert_eq!(lapsed[0].claim_version, 1);
        assert_eq!(lapsed[0].author, "old");
    }
}

#[tokio::test]
async fn the_returned_task_equals_get_task_with_its_brief() {
    for place in Place::all("equals") {
        let s = place.store().await;
        s.create_task(&NewTask::new("b", "x", "lead"), 1)
            .await
            .unwrap();
        assert!(s.claim_task_leased("b", "lead", 0, 2, 60).await.unwrap());
        assert!(s.finish_task("b", "lead", 1, 3, "done").await.unwrap());
        s.create_task(&NewTask::new("c", "x", "lead"), 1)
            .await
            .unwrap();
        assert!(s.claim_task_leased("c", "lead", 0, 2, 60).await.unwrap());
        assert!(s.finish_task("c", "lead", 1, 3, "done").await.unwrap());
        let mut new = NewTask::new("t", "x", "lead");
        new.brief = Some("do it".into());
        new.repo = Some("web".into());
        new.assignee = Some("ann".into());
        new.blocked_by = vec!["b".into(), "c".into()];
        s.create_task(&new, 4).await.unwrap();
        let got = pick(&s, "ann", &NextFilter::default(), 10, 60)
            .await
            .unwrap();
        let stored = s.get_task("t").await.unwrap().unwrap();
        assert_eq!(got.task, stored, "{}", place.name());
        assert_eq!(got.task.brief.as_deref(), Some("do it"));
        assert_eq!(got.task.blocked_by.len(), 2);
    }
}

/// Makes the claim's update of `t` change the task or its blocker and then skip the row,
/// as another store changing it between the pick and the claim would.
async fn install_refusal_trigger(place: &Place, kind: &str) {
    let statements: Vec<String> = match place {
        Place::Turso { .. } => match kind {
            "waiting" => vec![
                "CREATE TRIGGER claim_next_refuse_waiting BEFORE UPDATE ON tasks
                 WHEN NEW.id = 't' BEGIN
                   UPDATE tasks SET state = 'failed' WHERE id = 'b';
                   SELECT RAISE(IGNORE);
                 END"
                .into(),
            ],
            "not_for_you" => vec![
                "CREATE TRIGGER claim_next_refuse_not_for_you BEFORE UPDATE ON tasks
                 WHEN NEW.id = 't' AND NEW.assignee IS NOT 'other' BEGIN
                   UPDATE tasks SET assignee = 'other' WHERE id = 't';
                   SELECT RAISE(IGNORE);
                 END"
                .into(),
            ],
            _ => unreachable!(),
        },
        Place::Postgres { .. } => match kind {
            "waiting" => vec![
                "CREATE OR REPLACE FUNCTION claim_next_refuse_waiting() RETURNS trigger AS $$
                 BEGIN
                   UPDATE tasks SET state = 'failed' WHERE id = 'b';
                   RETURN NULL;
                 END;
                 $$ LANGUAGE plpgsql"
                    .into(),
                "CREATE TRIGGER claim_next_refuse_waiting BEFORE UPDATE ON tasks
                 FOR EACH ROW WHEN (NEW.id = 't')
                 EXECUTE FUNCTION claim_next_refuse_waiting()"
                    .into(),
            ],
            "not_for_you" => vec![
                "CREATE OR REPLACE FUNCTION claim_next_refuse_not_for_you() RETURNS trigger AS $$
                 BEGIN
                   UPDATE tasks SET assignee = 'other' WHERE id = 't';
                   RETURN NULL;
                 END;
                 $$ LANGUAGE plpgsql"
                    .into(),
                "CREATE TRIGGER claim_next_refuse_not_for_you BEFORE UPDATE ON tasks
                 FOR EACH ROW WHEN (NEW.id = 't' AND NEW.assignee IS DISTINCT FROM 'other')
                 EXECUTE FUNCTION claim_next_refuse_not_for_you()"
                    .into(),
            ],
            _ => unreachable!(),
        },
    };
    place.sql(&statements).await;
}

async fn drop_refusal_triggers(place: &Place) {
    let statements: Vec<String> = match place {
        Place::Turso { .. } => vec![
            "DROP TRIGGER IF EXISTS claim_next_refuse_waiting".into(),
            "DROP TRIGGER IF EXISTS claim_next_refuse_not_for_you".into(),
        ],
        Place::Postgres { .. } => vec![
            "DROP TRIGGER IF EXISTS claim_next_refuse_waiting ON tasks".into(),
            "DROP TRIGGER IF EXISTS claim_next_refuse_not_for_you ON tasks".into(),
            "DROP FUNCTION IF EXISTS claim_next_refuse_waiting()".into(),
            "DROP FUNCTION IF EXISTS claim_next_refuse_not_for_you()".into(),
        ],
    };
    place.sql(&statements).await;
}

#[tokio::test]
async fn a_refusal_between_pick_and_claim_picks_again() {
    for place in Place::all("refused_pick") {
        let s = place.store().await;

        // The blocker is done at the pick, then failed at the claim: waiting, then "u".
        clear(&place).await;
        put_task(&place, "b", "done", None, 0, None, None, None, None).await;
        put_link(&place, "t", "b").await;
        put_task(&place, "t", "open", None, 0, None, None, None, None).await;
        put_task(&place, "u", "open", None, 0, None, None, None, None).await;
        install_refusal_trigger(&place, "waiting").await;
        let got = s
            .claim_next_task("ann", &NextFilter::default(), 100, 60)
            .await;
        drop_refusal_triggers(&place).await;
        let got = match got {
            Ok(Some(next)) => next,
            other => panic!(
                "{}: waiting between pick and claim: {other:?}",
                place.name()
            ),
        };
        assert_eq!(got.task.id, "u", "{}", place.name());
        assert_eq!(got.task.owner.as_deref(), Some("ann"));
        let b = s.get_task("b").await.unwrap().unwrap();
        assert_eq!(b.state, "failed", "{}", place.name());
        let t = s.get_task("t").await.unwrap().unwrap();
        assert_eq!(
            (t.state.as_str(), t.version),
            ("waiting", 0),
            "{}",
            place.name()
        );

        // The assignee fits at the pick, then changes at the claim: not_for_you, then "u".
        clear(&place).await;
        put_task(&place, "t", "open", None, 0, None, None, Some("ann"), None).await;
        put_task(&place, "u", "open", None, 0, None, None, None, None).await;
        install_refusal_trigger(&place, "not_for_you").await;
        let got = s
            .claim_next_task("ann", &NextFilter::default(), 100, 60)
            .await;
        drop_refusal_triggers(&place).await;
        let got = match got {
            Ok(Some(next)) => next,
            other => panic!(
                "{}: not_for_you between pick and claim: {other:?}",
                place.name()
            ),
        };
        assert_eq!(got.task.id, "u", "{}", place.name());
        assert_eq!(got.task.owner.as_deref(), Some("ann"));
        let t = s.get_task("t").await.unwrap().unwrap();
        assert_eq!(
            (t.state.as_str(), t.assignee.as_deref(), t.version),
            ("open", Some("other"), 0),
            "{}",
            place.name()
        );
    }
}

#[tokio::test]
async fn bad_arguments_are_refused_before_a_read_even_on_an_empty_board() {
    for place in Place::all("bad_args") {
        let s = place.store().await;
        let bad_owner = s
            .claim_next_task("bad\0owner", &NextFilter::default(), 100, 60)
            .await;
        assert!(
            matches!(&bad_owner, Err(Error::Refused { code, .. }) if code == "invalid"),
            "{}: {bad_owner:?}",
            place.name()
        );
        for ttl in [MAX_LEASE_SECS + 1, i64::MAX] {
            let bad_ttl = s
                .claim_next_task("ann", &NextFilter::default(), 100, ttl)
                .await;
            assert!(
                matches!(bad_ttl, Err(Error::Config(_))),
                "{}: {bad_ttl:?}",
                place.name()
            );
        }
        for repo in ["", "has space", "a//b", "bad\0repo"] {
            let bad_repo = s.claim_next_task("ann", &only(Some(repo)), 100, 60).await;
            assert!(
                matches!(&bad_repo, Err(Error::Refused { code, .. }) if code == "invalid"),
                "{}: {repo:?}: {bad_repo:?}",
                place.name()
            );
        }
        let ok = s
            .claim_next_task("ann", &NextFilter::default(), 100, MAX_LEASE_SECS)
            .await
            .unwrap();
        assert!(ok.is_none());

        place
            .sql(&["ALTER TABLE tasks RENAME TO tasks_gone".into()])
            .await;
        let read = s
            .claim_next_task("ann", &NextFilter::default(), 100, 60)
            .await;
        assert!(
            matches!(read, Err(Error::Backend(_))),
            "{}: {read:?}",
            place.name()
        );
        for (owner, filter, ttl) in [
            ("bad\0owner", NextFilter::default(), 60),
            ("ann", NextFilter::default(), MAX_LEASE_SECS + 1),
            ("ann", only(Some("has space")), 60),
        ] {
            let got = s.claim_next_task(owner, &filter, 100, ttl).await;
            assert!(
                matches!(got, Err(Error::Config(_) | Error::Refused { .. })),
                "{}: {got:?}",
                place.name()
            );
        }
    }
}

#[tokio::test]
async fn a_repo_filter_takes_no_character_as_a_pattern() {
    for place in Place::all("repo_pattern") {
        let s = place.store().await;
        for (asked, other) in [
            ("my_repo", "myXrepo"),
            ("a%", "abc"),
            ("a%b", "axxb"),
            ("web", "Web"),
        ] {
            clear(&place).await;
            put_task(&place, "a", "open", None, 0, None, Some(other), None, None).await;
            let got = pick(&s, "ann", &only(Some(asked)), 100, 60).await;
            assert!(got.is_none(), "{}: {asked} gave {other}", place.name());
            put_task(&place, "b", "open", None, 0, None, Some(asked), None, None).await;
            let got = pick(&s, "ann", &only(Some(asked)), 100, 60).await;
            assert_eq!(got.unwrap().task.id, "b", "{}: {asked}", place.name());
        }
    }
}

/// Makes the next `losses` updates of a task change nothing, as when another store wins
/// each time between the pick and the claim.
async fn lose_claims(place: &Place, losses: u32) {
    let statements = match place {
        Place::Turso { .. } => vec![
            "CREATE TABLE lost (n INTEGER)".into(),
            format!(
                "CREATE TRIGGER lose_claims BEFORE UPDATE ON tasks
                 WHEN (SELECT COUNT(*) FROM lost) < {losses} BEGIN
                   INSERT INTO lost VALUES (1);
                   SELECT RAISE(IGNORE);
                 END"
            ),
        ],
        Place::Postgres { .. } => vec![
            "CREATE SEQUENCE lost".into(),
            format!(
                "CREATE FUNCTION lose_claims() RETURNS trigger AS $$
                 BEGIN
                   IF nextval('lost') <= {losses} THEN RETURN NULL; END IF;
                   RETURN NEW;
                 END;
                 $$ LANGUAGE plpgsql"
            ),
            "CREATE TRIGGER lose_claims BEFORE UPDATE ON tasks
             FOR EACH ROW EXECUTE FUNCTION lose_claims()"
                .into(),
        ],
    };
    place.sql(&statements).await;
}

#[tokio::test]
async fn the_sixteenth_pick_can_win_and_there_is_no_seventeenth() {
    for (losses, ended) in [(15, false), (16, false), (15, true), (16, true)] {
        for place in Place::all(&format!("picks_{losses}_{ended}")) {
            let s = place.store().await;
            let (state, owner, lease) = if ended {
                ("claimed", Some("old"), Some(100))
            } else {
                ("open", None, None)
            };
            put_task(&place, "t", state, owner, 1, lease, None, None, None).await;
            lose_claims(&place, losses).await;
            let got = s
                .claim_next_task("ann", &NextFilter::default(), 100, 60)
                .await;
            let stored = s.get_task("t").await.unwrap().unwrap();
            let at = format!("{}: {losses} lost, ended {ended}", place.name());
            if losses == 15 {
                assert_eq!(got.unwrap().unwrap().task.id, "t", "{at}");
                assert_eq!(stored.version, 2, "{at}");
            } else {
                assert!(
                    matches!(got, Err(Error::Busy { attempts: 16 })),
                    "{at}: {got:?}"
                );
                assert_eq!(stored.version, 1, "{at}");
                assert_eq!(stored.owner.as_deref(), owner, "{at}");
                assert!(s.list_failures().await.unwrap().is_empty(), "{at}");
            }
        }
    }
}

#[tokio::test]
async fn a_takeover_that_another_caller_won_picks_again() {
    for place in Place::all("lost_takeover") {
        let s = place.store().await;
        let old = Some("old");
        put_task(
            &place,
            "t",
            "claimed",
            old,
            1,
            Some(100),
            None,
            None,
            Some(1),
        )
        .await;
        put_task(&place, "u", "open", None, 0, None, None, None, Some(2)).await;
        let statements = match &place {
            Place::Turso { .. } => vec![
                "CREATE TRIGGER lose_takeover BEFORE UPDATE ON tasks
                 WHEN NEW.id = 't' AND NEW.owner = 'ann' BEGIN
                   UPDATE tasks SET lease_until = 1000 WHERE id = 't';
                   SELECT RAISE(IGNORE);
                 END"
                .into(),
            ],
            Place::Postgres { .. } => vec![
                "CREATE FUNCTION lose_takeover() RETURNS trigger AS $$
                 BEGIN
                   UPDATE tasks SET lease_until = 1000 WHERE id = 't';
                   RETURN NULL;
                 END;
                 $$ LANGUAGE plpgsql"
                    .into(),
                "CREATE TRIGGER lose_takeover BEFORE UPDATE ON tasks
                 FOR EACH ROW WHEN (NEW.id = 't' AND NEW.owner = 'ann')
                 EXECUTE FUNCTION lose_takeover()"
                    .into(),
            ],
        };
        place.sql(&statements).await;
        let got = pick(&s, "ann", &NextFilter::default(), 100, 60).await;
        let got = got.expect("u is ready");
        assert_eq!(got.task.id, "u", "{}", place.name());
        assert!(!got.taken_over, "{}", place.name());
    }
}

/// A claim raises the version, so it cannot win a task at the highest number, which only a
/// restored board can have. Such a task must not stand in the way of the others.
#[tokio::test]
async fn a_task_at_the_highest_version_is_left_out() {
    for place in Place::all("highest_version") {
        let s = place.store().await;
        for (state, owner, lease) in [("open", None, None), ("claimed", Some("old"), Some(100))] {
            clear(&place).await;
            let (max, last) = (i64::MAX, i64::MAX - 1);
            put_task(&place, "max", state, owner, max, lease, None, None, Some(1)).await;
            put_task(
                &place,
                "last",
                state,
                owner,
                last,
                lease,
                None,
                None,
                Some(2),
            )
            .await;
            let got = pick(&s, "ann", &NextFilter::default(), 100, 60).await;
            let got = got.expect("one below the highest is ready").task;
            assert_eq!((got.id.as_str(), got.version), ("last", max));
            assert_eq!(s.get_task("last").await.unwrap().unwrap(), got);
            let none = pick(&s, "ann", &NextFilter::default(), 100, 60).await;
            assert!(none.is_none(), "{}: {state}: {none:?}", place.name());
            let stored = s.get_task("max").await.unwrap().unwrap();
            assert_eq!((stored.state.as_str(), stored.version), (state, max));
        }
    }
}

struct Rolls(u64);

impl Rolls {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap() % n
    }
}

fn random_board(seed: u64) -> Snapshot {
    let mut r = Rolls(seed);
    let mut board = Snapshot::default();
    let n = 3 + r.below(5);
    let states = [
        "open",
        "open",
        "open",
        "claimed",
        "claimed",
        "done",
        "failed",
        "cancelled",
    ];
    let repos = [None, Some("a"), Some("b"), Some("web")];
    let assignees = [
        None,
        Some("pc"),
        Some("pc/alice"),
        Some("pc2"),
        Some("other"),
    ];
    for i in 0..n {
        let prefix = ["t", "T", "a", "B"][r.below(4)];
        let mut task = Task::new(format!("{prefix}{i}"), "x");
        task.state = states[r.below(states.len())].into();
        task.version = r.below(3) as i64;
        task.owner = if task.state == "claimed" {
            Some(["old", "pc/alice"][r.below(2)].into())
        } else {
            None
        };
        task.lease_until = if task.state == "claimed" {
            [None, Some(99), Some(100), Some(101)][r.below(4)]
        } else {
            None
        };
        task.repo = repos[r.below(repos.len())].map(Into::into);
        task.assignee = assignees[r.below(assignees.len())].map(Into::into);
        task.created_by = Some("lead".into());
        task.created_at = Some(1);
        task.updated_at = [None, Some(1), Some(2), Some(3)][r.below(4)];
        task.brief = [None, Some("brief")][r.below(2)].map(Into::into);
        board.tasks.push(task);
    }
    let ids: Vec<String> = board.tasks.iter().map(|t| t.id.clone()).collect();
    for id in &ids {
        if r.below(2) == 0 {
            let blocker = if r.below(3) == 0 {
                "missing".to_owned()
            } else {
                ids[r.below(ids.len())].clone()
            };
            if &blocker != id {
                board.links.push(Link::new(id.clone(), blocker));
            }
        }
    }
    for repo in ["a", "b", "web"] {
        if r.below(2) == 0 {
            board
                .repo_limits
                .push(RepoLimit::new(repo, r.below(3) as i64));
        }
    }
    board
}

async fn can_win(s: &Db, owner: &str, filter: &NextFilter, now: i64, ttl: i64) -> bool {
    let tasks = s.list_tasks(None).await.unwrap();
    for task in tasks {
        if let Some(repo) = &filter.repo
            && task.repo.as_deref() != Some(repo.as_str())
        {
            continue;
        }
        for reclaim in [false, true] {
            let got = if reclaim {
                s.reclaim_expired(&task.id, owner, task.version, now, ttl)
                    .await
            } else {
                s.claim_task_leased(&task.id, owner, task.version, now, ttl)
                    .await
            };
            match got {
                Ok(true) => return true,
                Ok(false) => {}
                Err(Error::Refused { code, .. })
                    if matches!(&*code, "not_for_you" | "waiting" | "repo_full") => {}
                Err(e) => panic!(
                    "{} trying {}: {e:?}",
                    task.id,
                    if reclaim { "reclaim" } else { "claim" }
                ),
            }
        }
    }
    false
}

#[tokio::test]
async fn none_agrees_with_trying_every_task_on_a_copy() {
    for place in Place::all("random") {
        let s = place.store().await;
        for seed in 0..3u64 {
            for b in 0..6u64 {
                let board = random_board(seed * 100 + b);
                let filter = if b % 2 == 0 {
                    NextFilter::default()
                } else {
                    only(Some(["a", "b", "web"][(b as usize) % 3]))
                };
                clear(&place).await;
                s.restore(&board, 0).await.unwrap();
                let got = s
                    .claim_next_task("pc/alice", &filter, 100, 60)
                    .await
                    .unwrap();
                clear(&place).await;
                s.restore(&board, 0).await.unwrap();
                let expected = can_win(&s, "pc/alice", &filter, 100, 60).await;
                assert_eq!(
                    got.is_some(),
                    expected,
                    "{} seed {seed} board {b}: {:?}",
                    place.name(),
                    filter
                );
            }
        }
    }
}

#[tokio::test]
async fn a_pick_stays_fast_with_a_full_repo() {
    for count in [200usize, 5000] {
        for place in Place::all(&format!("size{count}")) {
            let s = place.store().await;
            let columns = place.columns().await;
            assert!(
                columns
                    .iter()
                    .any(|c| c.table == "tasks" && c.name == "id" && c.is_text),
                "{}",
                place.name()
            );
            s.set_repo_limit("full", Some(1)).await.unwrap();
            let rows = match &place {
                Place::Turso { .. } => format!(
                    "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {count})
                     SELECT 'f' || i, 'x', 'open', 0, 'full' FROM n"
                ),
                Place::Postgres { .. } => format!(
                    "SELECT 'f' || i, 'x', 'open', 0, 'full'
                     FROM generate_series(1, {count}) i"
                ),
            };
            place
                .sql(&[format!(
                    "INSERT INTO tasks (id, title, state, version, repo) {rows}"
                )])
                .await;
            place
                .sql(&[
                    "INSERT INTO tasks (id, title, state, owner, version, lease_until, repo,
                     updated_at) VALUES ('held', 'x', 'claimed', 'old', 1, 200, 'full', 0)"
                        .into(),
                    "INSERT INTO tasks (id, title, state, version, repo, updated_at)
                     VALUES ('free', 'x', 'open', 0, 'free', 999)"
                        .into(),
                ])
                .await;
            if matches!(place, Place::Postgres { .. }) {
                place.sql(&["ANALYZE tasks".into()]).await;
            }
            let started = Instant::now();
            let got = pick(&s, "ann", &NextFilter::default(), 100, 60).await;
            let took = started.elapsed();
            let got = got.expect("the free task is ready");
            assert_eq!(got.task.id, "free", "{}: {count}", place.name());
            eprintln!(
                "{}: {count} open tasks in a full repo: {took:?}",
                place.name()
            );
        }
    }
}

#[tokio::test]
async fn a_claim_that_stays_blocked_gives_its_own_busy() {
    for place in Place::all("blocked_claim") {
        let s = place.store().await;
        put_task(&place, "t", "open", None, 0, None, None, None, None).await;
        let filter = NextFilter::default();
        let claim = || s.claim_next_task("ann", &filter, 100, 60);
        let got = match &place {
            Place::Turso { dir, .. } => {
                let holder = place::turso_connection(dir).await;
                holder.execute("BEGIN IMMEDIATE", ()).await.unwrap();
                let held = "UPDATE tasks SET title = 'held'";
                holder.execute(held, ()).await.unwrap();
                let got = claim().await;
                holder.execute("ROLLBACK", ()).await.unwrap();
                got
            }
            Place::Postgres { url, schema } => {
                let mut holder = place::pg_connection(url, schema).await;
                let mut held = holder.begin().await.unwrap();
                sqlx::query("SELECT 1 FROM tasks FOR UPDATE")
                    .execute(&mut *held)
                    .await
                    .unwrap();
                let got = claim().await;
                held.rollback().await.unwrap();
                got
            }
        };
        assert!(
            matches!(got, Err(Error::Busy { attempts }) if attempts == lock_busy(&place)),
            "{}: {got:?}",
            place.name()
        );
        let stored = s.get_task("t").await.unwrap().unwrap();
        assert_eq!((stored.state.as_str(), stored.version), ("open", 0));
    }
}

/// With an index on `id`, Postgres may give tied rows in the order of the database's
/// locale, which can be the order of the bytes by chance.
#[tokio::test]
async fn the_order_of_ids_does_not_come_from_an_index() {
    for place in Place::all("order_no_index") {
        if !matches!(place, Place::Postgres { .. }) {
            continue;
        }
        let s = place.store().await;
        place
            .sql(&["ALTER TABLE tasks DROP CONSTRAINT tasks_pkey".into()])
            .await;
        for ids in [["B", "a"], ["a", "B"]] {
            clear(&place).await;
            for id in ids {
                put_task(&place, id, "open", None, 0, None, None, None, Some(10)).await;
            }
            let got = pick(&s, "ann", &NextFilter::default(), 100, 60).await;
            assert_eq!(got.unwrap().task.id, "B", "{ids:?}");
        }
    }
}
