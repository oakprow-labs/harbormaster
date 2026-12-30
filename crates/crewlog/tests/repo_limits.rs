//! The limit on how many tasks of one repo may be claimed at once (ADR 0066). Each test
//! runs on every database in `place`. What happens at one moment is in `claim_races.rs`.

use std::pin::pin;
use std::time::{Duration, Instant};

use crewlog::{Db, Error, NewTask, Note, RepoLimit, SCHEMA_NUMBER, Snapshot, Store, Task};
use tokio::time::{sleep, timeout};

mod place;

use place::Place;

/// Longer than any claim may take, however slow the machine is.
const LONG: Duration = Duration::from_secs(15);

/// What `0.2.0-alpha.2` leaves, in types that both databases know.
const ALPHA_2: [&str; 6] = [
    "CREATE TABLE notes (id TEXT PRIMARY KEY, ts BIGINT NOT NULL, author TEXT NOT NULL,
     kind TEXT NOT NULL, body TEXT NOT NULL, task TEXT, received_at BIGINT)",
    "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL, state TEXT NOT NULL,
     owner TEXT, version BIGINT NOT NULL, lease_until BIGINT, repo TEXT, assignee TEXT,
     created_by TEXT, created_at BIGINT, updated_at BIGINT, brief TEXT)",
    "CREATE TABLE schema_version (id INTEGER PRIMARY KEY, version BIGINT NOT NULL)",
    "INSERT INTO schema_version VALUES (1, 2)",
    "INSERT INTO tasks VALUES
     ('t1', 'x', 'claimed', 'pc/ann', 3, 130, 'web', 'pc', 'lead', 10, 100, 'do this'),
     ('t2', 'x', 'open', NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, NULL)",
    "INSERT INTO notes VALUES ('n1', 7, 'pc/ann', 'handoff', 'keep me', 't1', 101)",
];

async fn columns(place: &Place) -> Vec<(String, String, bool)> {
    let all = place.columns().await;
    all.into_iter()
        .map(|c| (c.table, c.name, c.is_text))
        .collect()
}

#[tokio::test]
async fn an_upgrade_from_alpha_2_keeps_every_row_and_adds_the_new_tables() {
    for place in Place::all("alpha_2") {
        let s = place.unmigrated().await;
        place.sql(&ALPHA_2.map(str::to_owned)).await;
        let before = columns(&place).await;
        let n1 = s.get_note("n1").await.unwrap().unwrap();

        s.migrate().await.unwrap();
        drop(s);
        let s = place.store().await;

        let name = place.name();
        assert_eq!(SCHEMA_NUMBER, 7);
        let mut after = columns(&place).await;
        assert_eq!(after.len(), before.len() + 35, "{name}");
        after.retain(|c| !before.contains(c));
        let new = [
            ("failure_events", "id", true),
            ("failure_events", "failure", true),
            ("failure_events", "ts", false),
            ("failure_events", "what", true),
            ("failure_events", "author", true),
            ("failure_events", "result", true),
            ("failures", "id", true),
            ("failures", "task", true),
            ("failures", "claim_version", false),
            ("failures", "kind", true),
            ("failures", "author", true),
            ("failures", "ts", false),
            ("failures", "start_commit", true),
            ("failures", "fingerprint", true),
            ("failures", "summary", true),
            ("failures", "files", true),
            ("failures", "parent", true),
            ("lessons", "id", true),
            ("lessons", "failure", true),
            ("lessons", "repo", true),
            ("lessons", "paths", true),
            ("lessons", "text", true),
            ("lessons", "state", true),
            ("lessons", "times_shown", false),
            ("lessons", "times_failed_after", false),
            ("lessons", "test", true),
            ("repo_limits", "repo", true),
            ("repo_limits", "max_claims", false),
            ("task_blockers", "task", true),
            ("task_blockers", "blocker", true),
            ("task_ends", "task", true),
            ("task_ends", "version", false),
            ("task_ends", "state", true),
            ("task_ends", "owner", true),
            ("task_ends", "ended_at", false),
        ];
        let new = new.map(|(table, column, is_text)| (table.into(), column.into(), is_text));
        assert_eq!(after, new, "{name}");

        let board = s.snapshot().await.unwrap();
        let mut t1 = Task::new("t1", "x");
        (t1.state, t1.owner) = ("claimed".into(), Some("pc/ann".into()));
        (t1.version, t1.lease_until) = (3, Some(130));
        (t1.repo, t1.assignee) = (Some("web".into()), Some("pc".into()));
        (t1.created_by, t1.brief) = (Some("lead".into()), Some("do this".into()));
        (t1.created_at, t1.updated_at) = (Some(10), Some(100));
        assert_eq!(board.tasks[0], t1, "{name}");
        assert_eq!(board.tasks[1].id, "t2", "{name}");
        let mut kept = Note::new("n1", 7, "pc/ann", "handoff", "keep me");
        (kept.task, kept.received_at) = (Some("t1".into()), Some(101));
        assert_eq!((n1, board.notes), (kept.clone(), vec![kept]), "{name}");
        assert!(board.repo_limits.is_empty(), "{name}");
    }
}

/// Every database, and last a Postgres store that holds its database, as a server's does.
async fn boards(test: &str) -> Vec<(Place, Db)> {
    let mut boards = Vec::new();
    for place in Place::all(test) {
        let s = place.store().await;
        boards.push((place, s));
    }
    for place in Place::all(test) {
        if matches!(place, Place::Postgres { .. }) {
            let s = place.store().await;
            s.hold().await.unwrap();
            boards.push((place, s));
        }
    }
    boards
}

/// Open tasks in `repo`, made at 0.
async fn create(s: &Db, repo: Option<&str>, ids: &[&str]) {
    for id in ids {
        let mut new = NewTask::new(*id, "x", "lead");
        new.repo = repo.map(Into::into);
        assert!(s.create_task(&new, 0).await.unwrap().created);
    }
}

/// Ann claims the open task at version 0 for 30 seconds.
async fn claim(s: &Db, id: &str, now: i64) -> Result<bool, Error> {
    s.claim_task_leased(id, "ann", 0, now, 30).await
}

/// Bob takes over the first claim for 30 seconds.
async fn take_over(s: &Db, id: &str, now: i64) -> Result<bool, Error> {
    s.reclaim_expired(id, "bob", 1, now, 30).await
}

#[track_caller]
fn assert_refused(got: Result<bool, Error>, word: &str, says: &str) {
    match got {
        Err(Error::Refused { code, message }) => {
            assert_eq!((code.as_str(), message.as_str()), (word, says));
        }
        other => panic!("{other:?} and not {says}"),
    }
}

async fn repos(s: &Db, now: i64) -> Vec<(String, Option<i64>, i64)> {
    let repos = s.list_repos(now).await.unwrap();
    repos
        .into_iter()
        .map(|r| (r.repo, r.limit, r.claimed))
        .collect()
}

#[tokio::test]
async fn a_repo_takes_as_many_claims_as_its_limit_and_no_other_repo_counts() {
    for (_place, s) in boards("full").await {
        s.set_repo_limit("web", Some(2)).await.unwrap();
        create(&s, Some("web"), &["t1", "t2", "t3", "t4"]).await;
        create(&s, Some("Web"), &["upper1", "upper2", "upper3"]).await;
        create(&s, Some("web/api"), &["below"]).await;
        create(&s, None, &["none1", "none2", "none3"]).await;
        assert!(claim(&s, "upper1", 90).await.unwrap());
        assert!(claim(&s, "none1", 90).await.unwrap());

        assert!(claim(&s, "t1", 100).await.unwrap());
        assert!(claim(&s, "t2", 105).await.unwrap());
        let before = s.snapshot().await.unwrap();
        let says = "web is full: 2 claimed, the limit is 2; the next lease ends at 130";
        assert_refused(claim(&s, "t3", 110).await, "repo_full", says);
        assert_eq!(s.snapshot().await.unwrap(), before);
        for id in ["upper2", "upper3", "below", "none2", "none3"] {
            assert!(claim(&s, id, 110).await.unwrap(), "{id}");
        }

        assert!(s.finish_task("t1", "ann", 1, 111, "failed").await.unwrap());
        assert!(claim(&s, "t3", 111).await.unwrap());
        let says = "web is full: 2 claimed, the limit is 2; the next lease ends at 135";
        assert_refused(claim(&s, "t4", 112).await, "repo_full", says);
        assert!(s.release_task("t2", "ann", 1, 113).await.unwrap());
        assert!(claim(&s, "t4", 113).await.unwrap());
    }
}

/// The one claim that counts ends at 130.
#[tokio::test]
async fn a_place_is_free_from_the_second_a_lease_ends() {
    for (_place, s) in boards("second").await {
        for (now, free) in [(129, false), (130, true), (131, true)] {
            for by_takeover in [false, true] {
                let repo = format!("web{now}-{by_takeover}");
                let [held, wanted] = ["held", "wanted"].map(|id| format!("{id}-{repo}"));
                create(&s, Some(&repo), &[&held, &wanted]).await;
                if by_takeover {
                    assert!(claim(&s, &wanted, 50).await.unwrap());
                }
                s.set_repo_limit(&repo, Some(1)).await.unwrap();
                assert!(claim(&s, &held, 100).await.unwrap());

                let got = if by_takeover {
                    take_over(&s, &wanted, now).await
                } else {
                    claim(&s, &wanted, now).await
                };
                if free {
                    assert!(got.unwrap(), "{repo}");
                    let says = format!(
                        "{repo} is full: 1 claimed, the limit is 1; the next lease ends at {}",
                        now + 30
                    );
                    assert_refused(take_over(&s, &held, now).await, "repo_full", &says);
                } else {
                    let says = format!(
                        "{repo} is full: 1 claimed, the limit is 1; the next lease ends at 130"
                    );
                    assert_refused(got, "repo_full", &says);
                }
            }
        }
        let own = "a claim that ended does not stand in its own way";
        create(&s, Some("own"), &["own"]).await;
        s.set_repo_limit("own", Some(1)).await.unwrap();
        assert!(claim(&s, "own", 100).await.unwrap());
        assert!(!take_over(&s, "own", 129).await.unwrap(), "{own}");
        assert!(take_over(&s, "own", 130).await.unwrap(), "{own}");
    }
}

#[tokio::test]
async fn a_limit_of_0_pauses_a_repo_and_lets_every_holder_go_on() {
    for (_place, s) in boards("paused").await {
        create(&s, Some("web"), &["held", "back", "lapsed", "open"]).await;
        assert!(claim(&s, "lapsed", 50).await.unwrap());
        assert!(claim(&s, "held", 100).await.unwrap());
        assert!(claim(&s, "back", 100).await.unwrap());
        s.set_repo_limit("web", Some(0)).await.unwrap();

        let says = "web is paused: its limit is 0";
        assert_refused(claim(&s, "open", 110).await, "repo_full", says);
        assert_refused(take_over(&s, "lapsed", 110).await, "repo_full", says);
        assert!(s.renew_lease("held", "ann", 1, 129, 60).await.unwrap());
        assert!(s.renew_lease("held", "ann", 1, 188, 60).await.unwrap());
        let note = Note::new("n", 1, "ann", "handoff", "x");
        let noted = s.insert_note_fenced(&note, "held", "ann", 1, 189).await;
        assert!(noted.unwrap());
        assert!(s.finish_task("held", "ann", 1, 190, "done").await.unwrap());
        assert!(s.release_task("back", "ann", 1, 110).await.unwrap());
        assert_refused(claim(&s, "open", 200).await, "repo_full", says);

        s.set_repo_limit("web", None).await.unwrap();
        for id in ["open", "lapsed"] {
            let got = match id {
                "open" => claim(&s, id, 200).await,
                _ => take_over(&s, id, 200).await,
            };
            assert!(got.unwrap(), "{id}");
        }
    }
}

#[tokio::test]
async fn a_lower_limit_ends_no_claim_and_refuses_no_renewal() {
    for (_place, s) in boards("lower").await {
        create(&s, Some("web"), &["t1", "t2", "t3", "t4"]).await;
        for (id, now) in [("t1", 100), ("t2", 101), ("t3", 102)] {
            assert!(claim(&s, id, now).await.unwrap());
        }
        s.set_repo_limit("web", Some(1)).await.unwrap();
        assert_eq!(repos(&s, 110).await, [("web".into(), Some(1), 3)]);
        for (id, now) in [("t1", 110), ("t2", 111), ("t3", 112)] {
            assert!(s.renew_lease(id, "ann", 1, now, 30).await.unwrap(), "{id}");
        }
        for (id, claimed, next) in [("t1", 3, 140), ("t2", 2, 141), ("t3", 1, 142)] {
            let says = format!(
                "web is full: {claimed} claimed, the limit is 1; the next lease ends at {next}"
            );
            assert_refused(claim(&s, "t4", 120).await, "repo_full", &says);
            assert!(s.release_task(id, "ann", 1, 120).await.unwrap());
        }
        assert!(claim(&s, "t4", 120).await.unwrap());
    }
}

/// The repo is full or paused, so every one of these claims is refused for that too.
#[tokio::test]
async fn a_full_repo_is_the_last_reason_a_claim_gets() {
    for (_place, s) in boards("reason").await {
        create(&s, Some("web"), &["held", "open", "lapsed", "done"]).await;
        let mut new = NewTask::new("theirs", "x", "lead");
        new.repo = Some("web".into());
        new.assignee = Some("pc".into());
        s.create_task(&new, 0).await.unwrap();
        new.id = "theirs ended".into();
        s.create_task(&new, 0).await.unwrap();
        let ended = s.claim_task_leased("theirs ended", "pc", 0, 50, 30).await;
        assert!(ended.unwrap());
        for id in ["lapsed", "done"] {
            assert!(claim(&s, id, 50).await.unwrap());
        }
        assert!(s.finish_task("done", "ann", 1, 60, "done").await.unwrap());
        assert!(claim(&s, "held", 100).await.unwrap());

        for (limit, full) in [
            (
                1,
                "web is full: 1 claimed, the limit is 1; the next lease ends at 130",
            ),
            (0, "web is paused: its limit is 0"),
        ] {
            s.set_repo_limit("web", Some(limit)).await.unwrap();
            let before = s.snapshot().await.unwrap();
            for (id, version) in [
                ("open", 1),
                ("held", 1),
                ("lapsed", 1),
                ("done", 1),
                ("no", 0),
            ] {
                let got = s.claim_task_leased(id, "bob", version, 110, 30).await;
                assert!(!got.unwrap(), "{id} at {limit}");
            }
            for (id, version) in [
                ("open", 0),
                ("held", 1),
                ("lapsed", 2),
                ("done", 1),
                ("no", 0),
            ] {
                let got = s.reclaim_expired(id, "bob", version, 110, 30).await;
                assert!(!got.unwrap(), "{id} at {limit}");
            }
            let other = s.claim_task_leased("theirs", "bob", 0, 110, 30).await;
            assert_refused(other, "not_for_you", "theirs is for pc, not bob");
            let other = s.reclaim_expired("theirs ended", "bob", 1, 110, 30).await;
            assert_refused(other, "not_for_you", "\"theirs ended\" is for pc, not bob");
            for got in [
                s.claim_task_leased("theirs", "pc/ann", 0, 110, 30).await,
                s.reclaim_expired("theirs ended", "pc", 1, 110, 30).await,
                claim(&s, "open", 110).await,
                take_over(&s, "lapsed", 110).await,
            ] {
                assert_refused(got, "repo_full", full);
            }
            assert_eq!(s.snapshot().await.unwrap(), before);
        }
    }
}

/// Only `0.1.0-alpha.1` and older stored a claim without a lease.
#[tokio::test]
async fn a_claim_without_an_end_counts_until_it_is_given_back() {
    for (_place, s) in boards("no_end").await {
        let mut board = Snapshot::default();
        for (id, lease_until) in [("endless", None), ("leased", Some(130))] {
            let mut t = Task::new(id, "x");
            t.repo = Some("web".into());
            t.state = "claimed".into();
            t.owner = Some("ann".into());
            t.lease_until = lease_until;
            board.tasks.push(t);
        }
        let mut open = Task::new("open", "x");
        open.repo = Some("web".into());
        board.tasks.push(open);
        board.repo_limits.push(RepoLimit::new("web", 1));
        s.restore(&board, 0).await.unwrap();

        let bob = async |now| s.claim_task_leased("open", "bob", 1, now, 30).await;
        for (now, says) in [
            (
                129,
                "web is full: 2 claimed, the limit is 1; the next lease ends at 130",
            ),
            (130, "web is full: 1 claimed, the limit is 1"),
            (i64::MAX - 30, "web is full: 1 claimed, the limit is 1"),
        ] {
            assert_refused(bob(now).await, "repo_full", says);
        }
        assert!(s.release_task("endless", "ann", 1, 200).await.unwrap());
        assert!(bob(200).await.unwrap());
    }
}

#[tokio::test]
async fn repos_with_a_limit_or_an_unfinished_task_are_listed() {
    for (_place, s) in boards("listed").await {
        assert_eq!(repos(&s, 0).await, []);
        create(&s, Some("api"), &["a1", "a2"]).await;
        create(&s, Some("old"), &["o1", "o2"]).await;
        create(&s, Some("web"), &["w1"]).await;
        create(&s, None, &["none"]).await;
        for id in ["a1", "o1", "o2", "w1", "none"] {
            assert!(claim(&s, id, 100).await.unwrap());
        }
        for (repo, limit) in [
            ("web", Some(9)),
            ("Zoo", Some(0)),
            ("web", Some(2)),
            ("no", None),
        ] {
            s.set_repo_limit(repo, limit).await.unwrap();
        }
        let row = |repo: &str, limit, claimed| (repo.to_owned(), limit, claimed);
        for (now, claimed) in [(129, 1), (130, 0)] {
            let expected = [
                row("Zoo", Some(0), 0),
                row("api", None, claimed),
                row("old", None, 2 * claimed),
                row("web", Some(2), claimed),
            ];
            assert_eq!(repos(&s, now).await, expected, "at {now}");
        }
        assert!(s.finish_task("o1", "ann", 1, 110, "done").await.unwrap());
        assert!(s.finish_task("o2", "ann", 1, 110, "failed").await.unwrap());
        assert!(s.finish_task("w1", "ann", 1, 110, "done").await.unwrap());
        for repo in ["Zoo", "Zoo", "never set"] {
            let name = repo.replace(' ', "-");
            s.set_repo_limit(&name, None).await.unwrap();
        }
        assert_eq!(
            repos(&s, 110).await,
            [row("api", None, 1), row("web", Some(2), 0)]
        );
    }
}

/// Makes the task and gives `new_repo`: whether its repo is new beside others.
async fn makes_new_repo(s: &Db, repo: Option<&str>, id: &str) -> bool {
    let mut new = NewTask::new(id, "x", "lead");
    new.repo = repo.map(Into::into);
    let made = s.create_task(&new, 0).await.unwrap();
    assert!(made.created, "{id}");
    let again = s.create_task(&new, 0).await.unwrap();
    assert!(!again.created && !again.new_repo, "{id}: nothing was made");
    made.new_repo
}

#[tokio::test]
async fn a_new_task_says_if_its_repo_is_new_beside_others() {
    for (_place, s) in boards("new_repo").await {
        assert!(!makes_new_repo(&s, None, "none").await);
        assert!(
            !makes_new_repo(&s, Some("web"), "t1").await,
            "the only repo"
        );
        assert!(!makes_new_repo(&s, Some("web"), "t2").await);
        assert!(!makes_new_repo(&s, None, "t3").await);
        assert!(makes_new_repo(&s, Some("Web"), "t4").await);
        assert!(!makes_new_repo(&s, Some("Web"), "t5").await, "there by now");
        s.set_repo_limit("api", Some(1)).await.unwrap();
        assert!(!makes_new_repo(&s, Some("api"), "t6").await, "a limit");
        assert!(makes_new_repo(&s, Some("docs"), "t7").await);
        assert!(claim(&s, "t7", 5).await.unwrap());
        assert!(!makes_new_repo(&s, Some("docs"), "t8").await, "a claim");
    }
}

/// A claimed task is unfinished too, and it is all that the board has.
#[tokio::test]
async fn a_repo_whose_only_task_is_claimed_is_another_repo() {
    for (place, s) in boards("claimed_only").await {
        create(&s, Some("web"), &["t1"]).await;
        assert!(claim(&s, "t1", 5).await.unwrap());
        let hinted = makes_new_repo(&s, Some("Web"), "t2").await;
        assert!(hinted, "{}", place.name());
    }
}

/// The answer to each create is worked out from the list before it.
#[tokio::test]
async fn a_repo_is_new_exactly_if_the_list_has_others_and_not_this_one() {
    const NAMES: [Option<&str>; 4] = [Some("web"), Some("Web"), Some("api"), None];
    for (place, s) in boards("agrees").await {
        let mut rolls = Rolls(1);
        let mut seen = [0; 3];
        for step in 0..300 {
            let name = NAMES[rolls.below(4)];
            let unfinished = s.list_tasks(Some("open")).await.unwrap();
            match (rolls.below(6), name, unfinished.first()) {
                (0, Some(repo), _) => {
                    let limit = [None, None, None, Some(3)][rolls.below(4)];
                    s.set_repo_limit(repo, limit).await.unwrap();
                }
                (1..4, _, Some(task)) => {
                    s.claim_task_leased(&task.id, "ann", 0, 5, 30)
                        .await
                        .unwrap();
                    let outcome = ["done", "failed"][rolls.below(2)];
                    let done = s.finish_task(&task.id, "ann", 1, 6, outcome).await;
                    assert!(done.unwrap());
                }
                _ => {
                    let there = repos(&s, 5).await;
                    let known = there.iter().any(|r| Some(r.0.as_str()) == name);
                    let expected = name.is_some() && !known && !there.is_empty();
                    let got = makes_new_repo(&s, name, &format!("t{step:03}")).await;
                    let at = format!("{}, step {step}: {name:?} beside {there:?}", place.name());
                    assert_eq!(got, expected, "{at}");
                    let case = if there.is_empty() {
                        0
                    } else {
                        1 + usize::from(got)
                    };
                    seen[case] += usize::from(name.is_some());
                }
            }
        }
        assert!(seen.iter().all(|n| *n >= 10), "{}: {seen:?}", place.name());
    }
}

/// The rule for the name is that of a new task. It counts bytes: `é` has two.
#[tokio::test]
async fn a_limit_below_0_or_for_no_name_is_refused_and_changes_nothing() {
    let longest = "é".repeat(100);
    let too_long = format!("{longest}a");
    for (_place, s) in boards("invalid").await {
        s.set_repo_limit("web", Some(1)).await.unwrap();
        let before = s.snapshot().await.unwrap();
        let names = ["a\0b", "", "a b", "a\n", "/a", "a/", "a//b", &too_long];
        let bad_names = names.map(|name| (name, Some(1), "`repo`"));
        let bad_limits = [-1, i64::MIN].map(|limit| ("web", Some(limit), "`limit`"));
        let removals = [("a\0b", None, "`repo`"), (&too_long, None, "`repo`")];
        for (repo, limit, says) in bad_names.into_iter().chain(bad_limits).chain(removals) {
            match s.set_repo_limit(repo, limit).await {
                Err(Error::Refused { code, message }) => {
                    assert_eq!(code, "invalid");
                    assert!(message.starts_with(says), "{repo:?} {limit:?}: {message}");
                }
                other => panic!("{repo:?} {limit:?}: {other:?}"),
            }
        }
        assert_eq!(s.snapshot().await.unwrap(), before);
        for (repo, limit) in [(longest.as_str(), 0), ("org/app", i64::MAX)] {
            s.set_repo_limit(repo, Some(limit)).await.unwrap();
            assert!(repos(&s, 0).await.contains(&(repo.into(), Some(limit), 0)));
        }
    }
}

/// Numbers that look random and are the same in every run.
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

/// Claims, takeovers, renewals and releases in an order that nobody chose, by one writer
/// whose clock does not go back. What each must answer is worked out from the rows.
#[tokio::test]
async fn random_calls_never_pass_a_limit_and_get_the_right_answer() {
    const LIMIT: usize = 2;
    for (place, s) in boards("random").await {
        s.set_repo_limit("web", Some(2)).await.unwrap();
        create(&s, Some("web"), &["t1", "t2", "t3", "t4", "t5"]).await;
        create(&s, Some("api"), &["a1", "a2", "a3"]).await;
        let (mut rolls, mut now) = (Rolls(1), 100);
        let (mut granted, mut refused, mut renewed_while_full) = (0, 0, 0);
        for step in 0..1000 {
            now += [0, 0, 1, 3][rolls.below(4)];
            let tasks = s.list_tasks(None).await.unwrap();
            let live = |t: &Task| t.state == "claimed" && t.lease_until.unwrap() > now;
            let web = |t: &Task| t.repo.as_deref() == Some("web");
            let claimed = tasks.iter().filter(|t| web(t) && live(t)).count();
            let at = format!("{}, step {step} at {now}", place.name());
            assert!(claimed <= LIMIT, "{at}: {claimed} claimed");

            let t = &tasks[rolls.below(tasks.len())];
            let owner = t.owner.as_deref().unwrap_or("ann");
            let ttl = i64::try_from(rolls.below(40)).unwrap();
            let (id, v) = (t.id.as_str(), t.version);
            let (got, possible, takes) = match rolls.below(7) {
                0..3 => {
                    let got = s.claim_task_leased(id, "ann", v, now, ttl).await;
                    (got, t.state == "open", true)
                }
                3 | 4 => {
                    let got = s.reclaim_expired(id, "bob", v, now, ttl).await;
                    (got, t.state == "claimed" && !live(t), true)
                }
                5 => (s.renew_lease(id, owner, v, now, ttl).await, live(t), false),
                _ => (s.release_task(id, owner, v, now).await, live(t), false),
            };
            let full = web(t) && claimed == LIMIT;
            if possible && takes && full {
                refused += 1;
                assert!(
                    matches!(&got, Err(Error::Refused { code, .. }) if code == "repo_full"),
                    "{at}: {got:?}"
                );
            } else {
                assert_eq!(got.unwrap(), possible, "{at}");
                granted += usize::from(possible && takes);
                renewed_while_full += usize::from(possible && !takes && full);
            }
        }
        let seen = (granted, refused, renewed_while_full);
        assert!(seen.0 > 50 && seen.1 > 50 && seen.2 > 20, "{seen:?}");
    }
}

/// Someone else has the lock of a claim in `web`, and Postgres does not end their transaction.
#[tokio::test]
async fn a_postgres_claim_waits_5_seconds_for_another_in_its_repo_and_writes_nothing() {
    for (place, s) in boards("waits").await {
        let Place::Postgres { url, schema } = &place else {
            continue;
        };
        create(&s, Some("web"), &["held", "back", "open"]).await;
        create(&s, Some("api"), &["other"]).await;
        for id in ["held", "back"] {
            assert!(claim(&s, id, 100).await.unwrap());
        }
        for repo in ["web", "api"] {
            s.set_repo_limit(repo, Some(3)).await.unwrap();
        }
        let mut raw = place::pg_connection(url, schema).await;
        let mut hung = sqlx::Connection::begin(&mut raw).await.unwrap();
        sqlx::query("SELECT 1 FROM repo_limits WHERE repo = 'web' FOR UPDATE")
            .execute(&mut *hung)
            .await
            .unwrap();

        assert!(s.renew_lease("held", "ann", 1, 110, 30).await.unwrap());
        assert!(s.release_task("back", "ann", 1, 110).await.unwrap());
        assert!(claim(&s, "other", 110).await.unwrap());
        assert_eq!(repos(&s, 110).await.len(), 2);

        let asked = Instant::now();
        let (busy, noted) = tokio::join!(timeout(LONG, claim(&s, "open", 110)), async {
            sleep(Duration::from_millis(300)).await;
            let note = Note::new("n", 1, "ann", "handoff", "x");
            timeout(LONG, s.insert_note(&note, 110)).await
        });
        let waited = asked.elapsed();
        let busy = busy.expect("the claim has no time limit");
        assert!(matches!(busy, Err(Error::Busy { attempts: 1 })), "{busy:?}");
        noted.expect("another write waits for good").unwrap();
        assert!(
            (Duration::from_secs(5)..Duration::from_secs(10)).contains(&waited),
            "{waited:?}"
        );
        assert_eq!(s.get_task("open").await.unwrap().unwrap().version, 0);

        let (full, ()) = tokio::join!(claim(&s, "open", 110), async {
            sleep(Duration::from_millis(300)).await;
            sqlx::query("UPDATE repo_limits SET max_claims = 1 WHERE repo = 'web'")
                .execute(&mut *hung)
                .await
                .unwrap();
            hung.commit().await.unwrap();
        });
        let says = "web is full: 1 claimed, the limit is 1; the next lease ends at 140";
        assert_refused(full, "repo_full", says);
    }
}

/// A future that nobody polls does not go on, like a program that was paused. It has the lock
/// of the repo by then.
#[tokio::test]
async fn a_program_that_stops_in_a_postgres_claim_holds_up_nobody_for_long() {
    for (place, s) in boards("stops").await {
        let Place::Postgres { url, schema } = &place else {
            continue;
        };
        create(&s, Some("web"), &["t1", "t2"]).await;
        s.set_repo_limit("web", Some(2)).await.unwrap();
        let program = place.store().await;
        let mut raw = place::pg_connection(url, schema).await;
        let mut first = sqlx::Connection::begin(&mut raw).await.unwrap();
        sqlx::query("SELECT 1 FROM repo_limits FOR UPDATE")
            .execute(&mut *first)
            .await
            .unwrap();
        let mut stopped = pin!(claim(&program, "t1", 100));
        let waits = timeout(Duration::from_millis(500), &mut stopped).await;
        assert!(waits.is_err(), "{waits:?}");
        first.rollback().await.unwrap();
        sleep(Duration::from_millis(300)).await;

        let (claimed, noted) = tokio::join!(timeout(LONG, claim(&s, "t2", 100)), async {
            sleep(Duration::from_millis(300)).await;
            let note = Note::new("n", 1, "ann", "handoff", "x");
            timeout(LONG, s.insert_note(&note, 100)).await
        });
        let claimed = claimed.expect("a claim waits for good");
        assert!(claimed.unwrap(), "the lock was not free in time");
        noted.expect("another write waits for good").unwrap();

        let late = stopped.await;
        assert!(matches!(late, Err(Error::Backend(_))), "{late:?}");
        assert_eq!(repos(&s, 100).await, [("web".into(), Some(2), 1)]);
        assert!(claim(&program, "t1", 100).await.unwrap());
    }
}
