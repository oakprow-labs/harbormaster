//! Tasks that wait for other tasks (ADR 0067). Each test runs on every database in `place`.

use std::task::Poll;
use std::time::Duration;

use crewlog::{Db, Error, Link, NewTask, Note, Snapshot, Store, Task};
use tokio::time::timeout;

mod place;

use place::Place;

/// What a build with the limits and without the links leaves, in types that both
/// databases know.
const NUMBER_3: [&str; 6] = [
    "CREATE TABLE notes (id TEXT PRIMARY KEY, ts BIGINT NOT NULL, author TEXT NOT NULL,
     kind TEXT NOT NULL, body TEXT NOT NULL, task TEXT, received_at BIGINT)",
    "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL, state TEXT NOT NULL,
     owner TEXT, version BIGINT NOT NULL, lease_until BIGINT, repo TEXT, assignee TEXT,
     created_by TEXT, created_at BIGINT, updated_at BIGINT, brief TEXT)",
    "CREATE TABLE repo_limits (repo TEXT PRIMARY KEY, max_claims BIGINT NOT NULL)",
    "CREATE TABLE schema_version (id INTEGER PRIMARY KEY, version BIGINT NOT NULL)",
    "INSERT INTO schema_version VALUES (1, 3)",
    "INSERT INTO tasks VALUES
     ('t', 'x', 'open', NULL, 0, NULL, 'web', NULL, 'lead', 10, 10, 'do this')",
];

#[tokio::test]
async fn an_upgrade_from_the_limits_adds_an_empty_table_and_no_task_waits() {
    for place in Place::all("number_3") {
        let s = place.unmigrated().await;
        place.sql(&NUMBER_3.map(str::to_owned)).await;
        for _ in 0..2 {
            s.migrate().await.unwrap();
        }
        let columns = place.columns().await;
        let links: Vec<_> = columns
            .iter()
            .filter(|c| c.table == "task_blockers")
            .map(|c| (c.name.as_str(), c.is_text))
            .collect();
        assert_eq!(links, [("task", true), ("blocker", true)]);
        let t = s.get_task("t").await.unwrap().unwrap();
        assert_eq!(
            (t.state.as_str(), t.brief.as_deref()),
            ("open", Some("do this"))
        );
        assert!(t.blocked_by.is_empty(), "{}", place.name());
        assert!(s.snapshot().await.unwrap().links.is_empty());
    }
}

/// Every database, and last a Postgres store that holds its database, as a server's does.
async fn boards(test: &str) -> Vec<(Place, Db)> {
    let mut boards = Vec::new();
    for held in [false, true] {
        for place in Place::all(test) {
            if held && !matches!(place, Place::Postgres { .. }) {
                continue;
            }
            let s = place.store().await;
            if held {
                s.hold().await.unwrap();
            }
            boards.push((place, s));
        }
    }
    boards
}

/// Puts tasks of `(id, state)` and links of `(task, blocker)` in the tables.
async fn put(place: &Place, tasks: &[(&str, &str)], links: &[(&str, &str)]) {
    let tasks = tasks.iter().map(|(id, state)| {
        format!("INSERT INTO tasks (id, title, state, version) VALUES ('{id}', 'x', '{state}', 0)")
    });
    let links = links
        .iter()
        .map(|(task, blocker)| format!("INSERT INTO task_blockers VALUES ('{task}', '{blocker}')"));
    place.sql(&tasks.chain(links).collect::<Vec<_>>()).await;
}

async fn clear(place: &Place) {
    let all = ["DELETE FROM tasks", "DELETE FROM task_blockers"];
    place.sql(&all.map(str::to_owned)).await;
}

type Seen = (String, String, Vec<(String, String)>);

/// The id, the reported state and the blockers of a task.
fn seen(t: &Task) -> Seen {
    let blockers = t.blocked_by.iter();
    let blockers = blockers.map(|b| (b.id.clone(), b.state.clone())).collect();
    (t.id.clone(), t.state.clone(), blockers)
}

async fn get(s: &Db, id: &str) -> Seen {
    seen(&s.get_task(id).await.unwrap().unwrap())
}

async fn list(s: &Db, state: Option<&str>) -> Vec<Seen> {
    s.list_tasks(state)
        .await
        .unwrap()
        .iter()
        .map(seen)
        .collect()
}

fn row(id: &str, state: &str, blockers: &[(&str, &str)]) -> Seen {
    let blockers = blockers.iter().map(|(b, s)| ((*b).into(), (*s).into()));
    (id.into(), state.into(), blockers.collect())
}

/// `done` is the one state of a blocker that lets a task go on. A row that was deleted by
/// hand is not done.
#[tokio::test]
async fn an_open_task_waits_until_every_blocker_is_done() {
    for (place, s) in boards("waits").await {
        let tasks = [
            ("b-claimed", "claimed"),
            ("b-done", "done"),
            ("b-done-2", "done"),
            ("b-failed", "failed"),
            ("b-open", "open"),
            ("b-waiting", "open"),
        ];
        put(&place, &tasks, &[("b-waiting", "b-open")]).await;
        let cases: [(&[(&str, &str)], &str); 9] = [
            (&[], "open"),
            (&[("b-done", "done")], "open"),
            (&[("b-done", "done"), ("b-done-2", "done")], "open"),
            (&[("b-done", "done"), ("b-open", "open")], "waiting"),
            (&[("b-claimed", "claimed"), ("b-done", "done")], "waiting"),
            (&[("b-failed", "failed")], "waiting"),
            (&[("b-open", "open")], "waiting"),
            (&[("b-waiting", "waiting")], "waiting"),
            (&[("b-gone", "missing")], "waiting"),
        ];
        for (i, (blockers, state)) in cases.into_iter().enumerate() {
            let id = format!("t{i}");
            let links: Vec<_> = blockers.iter().map(|(b, _)| (id.as_str(), *b)).collect();
            put(&place, &[(&id, "open")], &links).await;
            let name = place.name();
            assert_eq!(get(&s, &id).await, row(&id, state, blockers), "{name}");
        }
    }
}

#[tokio::test]
async fn only_an_open_task_is_reported_as_waiting() {
    for (place, s) in boards("only_open").await {
        put(&place, &[("b", "open")], &[]).await;
        for state in ["claimed", "done", "failed"] {
            put(&place, &[(state, state)], &[(state, "b")]).await;
            let shown = row(state, state, &[("b", "open")]);
            assert_eq!(get(&s, state).await, shown, "{}", place.name());
            let listed = list(&s, Some(state)).await;
            assert_eq!(listed, [shown], "{}", place.name());
        }
    }
}

/// Nothing is written on the task that waited, so a number that was read before is good.
#[tokio::test]
async fn the_last_blocker_that_is_done_opens_the_task_and_does_not_change_it() {
    for (place, s) in boards("opens").await {
        put(
            &place,
            &[("a", "open"), ("b", "open"), ("t", "open")],
            &[("t", "a"), ("t", "b")],
        )
        .await;
        let before = s.get_task("t").await.unwrap().unwrap();
        for (id, then) in [("a", "waiting"), ("b", "open")] {
            assert!(s.claim_task_leased(id, "ann", 0, 5, 30).await.unwrap());
            assert_eq!(get(&s, "t").await.1, "waiting", "{}", place.name());
            assert!(s.finish_task(id, "ann", 1, 6, "done").await.unwrap());
            assert_eq!(get(&s, "t").await.1, then, "{}", place.name());
        }
        let after = s.get_task("t").await.unwrap().unwrap();
        assert_eq!(
            (after.version, after.updated_at),
            (before.version, before.updated_at)
        );
        assert!(s.claim_task_leased("t", "ann", 0, 7, 30).await.unwrap());
    }
}

/// Puts a task that waits for `blockers`. It is open at version 0, or `ended`: claimed by ann at
/// version 1 until second 100. No call can make the second one, but deleting a blocker by hand
/// can, and so can an alpha that does not know the links.
async fn put_wanted(place: &Place, id: &str, ended: bool, blockers: &[&str]) {
    let links: Vec<_> = blockers.iter().map(|b| (id, *b)).collect();
    put(place, &[(id, "open")], &links).await;
    if ended {
        let sql = format!(
            "UPDATE tasks SET state = 'claimed', owner = 'ann', version = 1, lease_until = 100
             WHERE id = '{id}'"
        );
        place.sql(&[sql]).await;
    }
}

/// `owner` claims the open task of `put_wanted` at second 100, or takes over the `ended` one.
async fn take(s: &Db, id: &str, ended: bool, owner: &str) -> Result<bool, Error> {
    if ended {
        s.reclaim_expired(id, owner, 1, 100, 30).await
    } else {
        s.claim_task_leased(id, owner, 0, 100, 30).await
    }
}

#[tokio::test]
async fn only_a_blocker_that_is_done_lets_a_task_be_claimed_or_taken_over() {
    for (place, s) in boards("claim").await {
        let tasks = [
            ("b-claimed", "claimed"),
            ("b-done", "done"),
            ("b-failed", "failed"),
            ("b-open", "open"),
            ("b-waiting", "open"),
        ];
        put(&place, &tasks, &[("b-waiting", "b-open")]).await;
        for ended in [false, true] {
            for state in ["open", "waiting", "claimed", "failed", "missing", "done"] {
                let (id, blocker) = (format!("{state}-{ended}"), format!("b-{state}"));
                put_wanted(&place, &id, ended, &[&blocker]).await;
                let before = s.snapshot().await.unwrap();
                let got = take(&s, &id, ended, "bob").await;
                if state == "done" {
                    assert!(got.unwrap(), "{}, {id}", place.name());
                    let t = s.get_task(&id).await.unwrap().unwrap();
                    let held = (t.state.as_str(), t.owner.as_deref(), t.lease_until);
                    assert_eq!(held, ("claimed", Some("bob"), Some(130)));
                    assert_eq!(t.version, 1 + i64::from(ended));
                } else {
                    let says = format!("{id} is waiting for {blocker} ({state})");
                    assert_refused(got, "waiting", &says);
                    assert_eq!(s.snapshot().await.unwrap(), before, "{}", place.name());
                }
            }
        }
    }
}

/// Those that are done are left out, and at most five are named.
#[tokio::test]
async fn the_refusal_names_what_the_task_waits_for() {
    for (place, s) in boards("names").await {
        let tasks = [
            ("B", "claimed"),
            ("a b", "failed"),
            ("b1", "done"),
            ("b2", "open"),
            ("b3", "open"),
            ("b4", "open"),
        ];
        put(&place, &tasks, &[]).await;
        let five = "B (claimed), \"a b\" (failed), b2 (open), b3 (open), b4 (open)";
        let cases: [(&[&str], String); 4] = [
            (&["b2", "b1"], "b2 (open)".into()),
            (&["b1", "a b", "B"], "B (claimed), \"a b\" (failed)".into()),
            (&["b4", "b3", "b2", "b1", "a b", "B"], five.into()),
            (
                &["b4", "b3", "b2", "b1", "a b", "B", "gone", "lost"],
                format!("{five} and 2 more"),
            ),
        ];
        for (i, (blockers, named)) in cases.iter().enumerate() {
            for ended in [false, true] {
                let id = format!("t{i}-{ended}");
                put_wanted(&place, &id, ended, blockers).await;
                let says = format!("{id} is waiting for {named}");
                assert_refused(take(&s, &id, ended, "bob").await, "waiting", &says);
            }
        }
    }
}

/// A blocker's state can come from a restore or a hand-written backup, so the refusal shows
/// it as it shows an id or a name: on one line and cut after 100 characters.
#[tokio::test]
async fn a_waiting_refusal_shows_an_odd_or_long_blocker_state_in_quotes_or_cut() {
    let long = "x".repeat(5_000);
    let cut = format!("{}... (5000 bytes)", &long[..100]);
    for (state, shown) in [("op\nen", r#""op\nen""#.to_owned()), (long.as_str(), cut)] {
        let mut board = Snapshot::default();
        let mut blocker = Task::new("b", "x");
        blocker.state = state.into();
        board.tasks.extend([blocker, Task::new("t", "x")]);
        board.links.push(Link::new("t", "b"));
        for place in Place::all("odd_state") {
            let s = place.store().await;
            s.restore(&board, 1_767_000_000).await.unwrap();
            let t = s.get_task("t").await.unwrap().unwrap();
            let says = format!("t is waiting for b ({shown})");
            assert_refused(
                s.claim_task_leased("t", "bob", t.version, 100, 30).await,
                "waiting",
                &says,
            );
        }
    }
}

/// First what makes a claim false, then whom the task is for, then its blockers, and last the
/// limit of its repo.
#[tokio::test]
async fn a_task_that_waits_and_has_other_reasons_gives_the_first_one() {
    for (place, s) in boards("reasons").await {
        put(&place, &[("b", "open"), ("held", "open")], &[]).await;
        for ended in [false, true] {
            put_wanted(&place, &format!("any-{ended}"), ended, &["b"]).await;
            put_wanted(&place, &format!("for-pc-{ended}"), ended, &["b"]).await;
        }
        put_wanted(&place, "live", true, &["b"]).await;
        let set = [
            "UPDATE tasks SET repo = 'web' WHERE id <> 'b'",
            "UPDATE tasks SET assignee = 'pc' WHERE id LIKE 'for-pc-%'",
            "UPDATE tasks SET lease_until = 101 WHERE id = 'live'",
        ];
        place.sql(&set.map(str::to_owned)).await;
        assert!(
            s.claim_task_leased("held", "ann", 0, 100, 30)
                .await
                .unwrap()
        );

        for (limit, full) in [
            (
                2,
                "web is full: 2 claimed, the limit is 2; the next lease ends at 101",
            ),
            (0, "web is paused: its limit is 0"),
        ] {
            s.set_repo_limit("web", Some(limit)).await.unwrap();
            let before = s.snapshot().await.unwrap();
            let at = format!("{}, limit {limit}", place.name());
            for id in ["any", "for-pc"] {
                for wrong in [-1, 1] {
                    let open = format!("{id}-false");
                    let claimed = s.claim_task_leased(&open, "bob", wrong, 100, 30).await;
                    assert!(!claimed.unwrap(), "{at}, {open} at {wrong}");
                    let ended = format!("{id}-true");
                    let taken = s.reclaim_expired(&ended, "bob", 1 + wrong, 100, 30).await;
                    assert!(!taken.unwrap(), "{at}, {ended} at {}", 1 + wrong);
                }
            }
            for id in ["any-true", "live"] {
                let claimed = s.claim_task_leased(id, "bob", 1, 100, 30).await;
                assert!(!claimed.unwrap(), "{at}, {id} is not open");
            }
            let live = s.reclaim_expired("live", "bob", 1, 100, 30).await;
            assert!(!live.unwrap(), "{at}");

            for ended in [false, true] {
                let (any, for_pc) = (format!("any-{ended}"), format!("for-pc-{ended}"));
                let says = format!("{for_pc} is for pc, not bob");
                assert_refused(take(&s, &for_pc, ended, "bob").await, "not_for_you", &says);
                for (id, owner) in [(&any, "bob"), (&for_pc, "pc/ann")] {
                    let says = format!("{id} is waiting for b (open)");
                    assert_refused(take(&s, id, ended, owner).await, "waiting", &says);
                }
            }
            assert_eq!(s.snapshot().await.unwrap(), before, "{at}");

            for ended in [false, true] {
                let id = format!("any-{ended}");
                assert!(s.remove_blocker(&id, "b").await.unwrap());
                assert_refused(take(&s, &id, ended, "bob").await, "repo_full", full);
                put(&place, &[], &[(&id, "b")]).await;
            }
        }
    }
}

/// Why a claim was lost is worked out from the task, and that must know the new word too.
#[tokio::test]
async fn a_waiting_task_that_is_not_for_the_caller_or_in_a_full_repo_says_so() {
    for (place, s) in boards("lost").await {
        put(&place, &[("b", "open")], &[]).await;
        for id in ["for-pc", "in-web"] {
            let mut new = NewTask::new(id, "x", "lead");
            new.repo = Some("web".into());
            new.assignee = (id == "for-pc").then(|| "pc".into());
            assert!(s.create_task(&new, 0).await.unwrap().created);
            put(&place, &[], &[(id, "b")]).await;
        }
        s.set_repo_limit("web", Some(0)).await.unwrap();
        for (id, word) in [("for-pc", "not_for_you"), ("in-web", "waiting")] {
            assert_eq!(get(&s, id).await.1, "waiting");
            let lost = s.claim_task_leased(id, "ann", 0, 5, 30).await;
            assert!(
                matches!(&lost, Err(Error::Refused { code, .. }) if code == word),
                "{}: {lost:?}",
                place.name()
            );
        }
    }
}

/// A claim that is there is never ended, or kept from its holder, because of a blocker.
#[tokio::test]
async fn whoever_holds_a_task_that_waits_can_go_on_with_it() {
    for (place, s) in boards("holder").await {
        put(&place, &[("b", "open")], &[]).await;
        for id in ["done", "failed", "given-back"] {
            put_wanted(&place, id, true, &["b"]).await;
            assert!(s.renew_lease(id, "ann", 1, 99, 30).await.unwrap(), "{id}");
            assert!(s.renew_lease(id, "ann", 1, 128, 30).await.unwrap(), "{id}");
            let note = Note::new(id, 1, "ann", "handoff", "x");
            let noted = s.insert_note_fenced(&note, id, "ann", 1, 157).await;
            assert!(noted.unwrap(), "{}, {id}", place.name());
        }
        for id in ["done", "failed"] {
            assert!(s.finish_task(id, "ann", 1, 157, id).await.unwrap());
            assert_eq!(get(&s, id).await.1, id);
        }
        assert!(s.release_task("given-back", "ann", 1, 157).await.unwrap());
        assert_eq!(get(&s, "given-back").await.1, "waiting");
        let again = s.claim_task_leased("given-back", "ann", 2, 158, 30).await;
        assert_refused(again, "waiting", "given-back is waiting for b (open)");

        assert!(
            s.assign_task("given-back", Some("pc"), 2, 159)
                .await
                .unwrap()
        );
        let theirs = s.claim_task_leased("given-back", "pc", 3, 160, 30).await;
        assert_refused(theirs, "waiting", "given-back is waiting for b (open)");
    }
}

/// A small generator with a fixed start, so that a failure can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % 1_000_003).unwrap() % n
    }
}

const STORED: [&str; 4] = ["open", "claimed", "done", "failed"];

/// The rule a second time, for a whole board, so that one can check the other.
struct Model {
    tasks: Vec<(String, &'static str)>,
    links: Vec<(String, String)>,
}

impl Model {
    /// Ids that a locale would sort in another order. Some links lead to a task that is not
    /// there.
    fn random(random: &mut Random) -> Self {
        let ids = ["B", "a", "a-1", "a1", "b", "z", "é", "Ä", "0", "a b"];
        let mut tasks = Vec::new();
        let mut links = Vec::new();
        for id in ids {
            if random.below(8) > 0 {
                tasks.push((id.to_owned(), STORED[random.below(4)]));
            }
            for blocker in ids {
                if id != blocker && random.below(5) == 0 {
                    links.push((id.to_owned(), blocker.to_owned()));
                }
            }
        }
        tasks.sort();
        links.sort();
        Self { tasks, links }
    }

    fn stored(&self, id: &str) -> &'static str {
        let found = self.tasks.iter().find(|(t, _)| t == id);
        found.map_or("missing", |(_, state)| state)
    }

    fn blockers<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a str> {
        let of_task = self.links.iter().filter(move |(task, _)| task == id);
        of_task.map(|(_, blocker)| blocker.as_str())
    }

    fn reported(&self, id: &str) -> &'static str {
        match self.stored(id) {
            "open" if self.blockers(id).any(|b| self.stored(b) != "done") => "waiting",
            stored => stored,
        }
    }

    fn seen(&self) -> Vec<Seen> {
        let ids = self.tasks.iter().map(|(id, _)| id.as_str());
        ids.map(|id| {
            let blockers: Vec<_> = self.blockers(id).map(|b| (b, self.reported(b))).collect();
            row(id, self.reported(id), &blockers)
        })
        .collect()
    }
}

fn sorted(mut tasks: Vec<Seen>) -> Vec<Seen> {
    tasks.sort();
    tasks
}

#[tokio::test]
async fn random_boards_are_read_as_the_rule_says_by_every_way_to_read() {
    let mut random = Random(0x67);
    for (place, s) in boards("random").await {
        for round in 0..25 {
            let model = Model::random(&mut random);
            clear(&place).await;
            let tasks: Vec<_> = model.tasks.iter().map(|(t, s)| (t.as_str(), *s)).collect();
            let links = model.links.iter();
            let links: Vec<_> = links.map(|(t, b)| (t.as_str(), b.as_str())).collect();
            put(&place, &tasks, &links).await;

            let wanted = model.seen();
            let at = format!("{}, round {round}", place.name());
            for t in &wanted {
                assert_eq!(get(&s, &t.0).await, *t, "{at}");
            }
            assert_eq!(sorted(list(&s, None).await), wanted, "{at}");
            for state in STORED.into_iter().chain(["waiting", "missing", ""]) {
                let of_state = wanted.iter().filter(|t| t.1 == state).cloned();
                let of_state: Vec<_> = of_state.collect();
                assert_eq!(sorted(list(&s, Some(state)).await), of_state, "{at}");
            }

            let board = s.snapshot().await.unwrap();
            let stored = board
                .tasks
                .iter()
                .map(|t| (t.id.as_str(), t.state.as_str()));
            assert_eq!(stored.collect::<Vec<_>>(), tasks, "{at}");
            assert!(board.tasks.iter().all(|t| t.blocked_by.is_empty()), "{at}");
            let kept = links.iter().map(|(t, b)| Link::new(*t, *b));
            assert_eq!(board.links, kept.collect::<Vec<_>>(), "{at}");
        }
    }
}

/// Every task of a random board is asked for. One that is won stays unfinished, so the answer
/// for the others is the same.
#[tokio::test]
async fn random_boards_let_go_only_of_the_tasks_that_the_rule_lets_go() {
    let mut random = Random(0x25);
    for (place, s) in boards("random_claims").await {
        let (mut won, mut waited) = (0, 0);
        for round in 0..25 {
            let model = Model::random(&mut random);
            clear(&place).await;
            let tasks: Vec<_> = model.tasks.iter().map(|(t, s)| (t.as_str(), *s)).collect();
            let links = model.links.iter();
            let links: Vec<_> = links.map(|(t, b)| (t.as_str(), b.as_str())).collect();
            put(&place, &tasks, &links).await;
            let end = "UPDATE tasks SET version = 1, lease_until = 100 WHERE state = 'claimed'";
            place.sql(&[end.into()]).await;

            for (id, state) in &tasks {
                let at = format!("{}, round {round}, {id} is {state}", place.name());
                let ready = model.blockers(id).all(|b| model.stored(b) == "done");
                for ended in [false, true] {
                    let got = take(&s, id, ended, "bob").await;
                    if *state != if ended { "claimed" } else { "open" } {
                        assert!(!got.unwrap(), "{at}");
                    } else if ready {
                        assert!(got.unwrap(), "{at}");
                        won += 1;
                        break;
                    } else {
                        let code =
                            matches!(&got, Err(Error::Refused { code, .. }) if code == "waiting");
                        assert!(code, "{at}: {got:?}");
                        waited += 1;
                    }
                }
            }
        }
        assert!(won > 10 && waited > 50, "{won} won, {waited} waited");
    }
}

/// Another program has written that the blocker is done, or that the link is gone, and has not
/// committed it. The claim does not wait for it.
#[tokio::test]
async fn a_postgres_claim_goes_by_what_is_committed() {
    for (place, s) in boards("committed").await {
        let Place::Postgres { url, schema } = &place else {
            continue;
        };
        let mut raw = place::pg_connection(url, schema).await;
        for change in [
            "UPDATE tasks SET state = 'done' WHERE id = 'b'",
            "DELETE FROM task_blockers WHERE blocker = 'b'",
        ] {
            for ended in [false, true] {
                put(&place, &[("b", "claimed")], &[]).await;
                put_wanted(&place, "t", ended, &["b"]).await;
                for commit in [false, true] {
                    let mut other = sqlx::Connection::begin(&mut raw).await.unwrap();
                    let written = sqlx::query(change).execute(&mut *other).await.unwrap();
                    assert_eq!(written.rows_affected(), 1);
                    let early = timeout(Duration::from_secs(4), take(&s, "t", ended, "bob"));
                    let early = early.await.expect("the claim waits for the other program");
                    assert_refused(early, "waiting", "t is waiting for b (claimed)");
                    if commit {
                        other.commit().await.unwrap();
                        assert!(take(&s, "t", ended, "bob").await.unwrap(), "{change}");
                    } else {
                        other.rollback().await.unwrap();
                        let still = take(&s, "t", ended, "bob").await;
                        assert_refused(still, "waiting", "t is waiting for b (claimed)");
                    }
                }
                clear(&place).await;
            }
        }
    }
}

/// From each database into each other.
#[tokio::test]
async fn a_restored_board_waits_for_the_same_tasks() {
    let tasks = [("a", "failed"), ("b", "done"), ("t", "open"), ("u", "open")];
    let links = [("t", "a"), ("t", "b"), ("t", "gone"), ("u", "b")];
    for from in Place::all("links_from") {
        let s = from.store().await;
        put(&from, &tasks, &links).await;
        let before = list(&s, None).await;
        assert_eq!(
            (before[2].1.as_str(), before[3].1.as_str()),
            ("waiting", "open")
        );
        let board = s.snapshot().await.unwrap();
        for to in Place::all("links_to") {
            let target = to.unmigrated().await;
            target.restore(&board, 1_767_000_000).await.unwrap();
            let name = format!("{} to {}", from.name(), to.name());
            assert_eq!(list(&target, None).await, before, "{name}");
            assert_eq!(
                target.snapshot().await.unwrap().links,
                board.links,
                "{name}"
            );
        }
    }
}

/// A task that `lead` makes and that waits for `blockers`.
fn new_task(id: &str, blockers: &[&str]) -> NewTask {
    let mut new = NewTask::new(id, "x", "lead");
    new.blocked_by = blockers.iter().map(|b| (*b).into()).collect();
    new
}

/// Whether the call made the task.
async fn make(s: &Db, id: &str, blockers: &[&str]) -> bool {
    let made = s.create_task(&new_task(id, blockers), 10).await;
    made.unwrap().created
}

async fn finish(s: &Db, id: &str, outcome: &str) {
    let t = s.get_task(id).await.unwrap().unwrap();
    let claimed = s.claim_task_leased(id, "ann", t.version, 20, 30).await;
    assert!(claimed.unwrap());
    let done = s.finish_task(id, "ann", t.version + 1, 21, outcome).await;
    assert!(done.unwrap());
}

#[track_caller]
fn assert_refused<T: std::fmt::Debug>(got: Result<T, Error>, word: &str, says: &str) {
    match got {
        Err(Error::Refused { code, message }) => {
            assert_eq!((code.as_str(), message.as_str()), (word, says));
        }
        other => panic!("{other:?} and not {says}"),
    }
}

#[tokio::test]
async fn a_new_task_keeps_every_field_and_waits_for_the_tasks_it_names() {
    for (place, s) in boards("new").await {
        for id in ["é", "B", "a"] {
            assert!(make(&s, id, &[]).await);
        }
        finish(&s, "B", "done").await;
        let mut other_repo = new_task("other", &[]);
        other_repo.repo = Some("api".into());
        s.create_task(&other_repo, 10).await.unwrap();

        let mut new = new_task("t", &["é", "a", "B"]);
        new.brief = Some("do this".into());
        new.repo = Some("web".into());
        new.assignee = Some("pc".into());
        let made = s.create_task(&new, 10).await.unwrap();

        let name = place.name();
        assert!(made.created && made.new_repo, "{name}: {made:?}");
        let t = s.get_task("t").await.unwrap().unwrap();
        let blockers = [("B", "done"), ("a", "open"), ("é", "open")];
        assert_eq!(seen(&t), row("t", "waiting", &blockers), "{name}");
        let texts = [&t.brief, &t.repo, &t.assignee, &t.created_by].map(Option::as_deref);
        let wanted = ["do this", "web", "pc", "lead"].map(Some);
        assert_eq!((t.title.as_str(), texts), ("x", wanted), "{name}");
        assert_eq!((t.version, &t.owner), (0, &None), "{name}");
        assert_eq!((t.created_at, t.updated_at), (Some(10), Some(10)), "{name}");

        assert!(make(&s, "ready", &["B"]).await);
        assert_eq!(get(&s, "ready").await.1, "open", "{name}");
    }
}

#[tokio::test]
async fn one_unknown_blocker_of_three_stores_neither_the_task_nor_a_link() {
    for (place, s) in boards("unknown").await {
        for id in ["a", "b"] {
            assert!(make(&s, id, &[]).await);
        }
        let before = s.snapshot().await.unwrap();
        for blockers in [["gone", "a", "b"], ["a", "gone", "b"], ["a", "b", "gone"]] {
            let refused = s.create_task(&new_task("t", &blockers), 10).await;
            assert_refused(refused, "no_such_task", "there is no task gone");
            assert_eq!(s.snapshot().await.unwrap(), before, "{}", place.name());
        }
        let refused = s.create_task(&new_task("t", &["z 2", "a", "z1"]), 10).await;
        assert_refused(refused, "no_such_task", "there is no task \"z 2\"");
        assert_eq!(s.snapshot().await.unwrap(), before, "{}", place.name());

        assert!(make(&s, "gone", &[]).await);
        assert!(make(&s, "t", &["a", "b", "gone"]).await);
        assert_eq!(get(&s, "t").await.2.len(), 3, "{}", place.name());
    }
}

/// The links are not compared, because one may have been removed since.
#[tokio::test]
async fn asking_again_for_a_task_with_links_gives_false_and_changes_nothing() {
    for (place, s) in boards("again").await {
        for id in ["a", "b", "c"] {
            assert!(make(&s, id, &[]).await);
        }
        assert!(make(&s, "t", &["a", "b"]).await);
        assert!(make(&s, "after-t", &["t"]).await);
        let same = async |left: &str| {
            let before = s.snapshot().await.unwrap();
            let asked: [&[&str]; 5] = [&["a", "b"], &["b", "a"], &[], &["c"], &["gone"]];
            for blockers in asked {
                assert!(!make(&s, "t", blockers).await, "{left}, {}", place.name());
            }
            let mut other = new_task("t", &["a", "b"]);
            other.title = "y".into();
            let says = "a task with this `id` exists and has a different `title`";
            assert_refused(s.create_task(&other, 10).await, "already_exists", says);
            assert_eq!(
                s.snapshot().await.unwrap(),
                before,
                "{left}, {}",
                place.name()
            );
        };
        same("both").await;
        for blocker in ["a", "b"] {
            assert!(s.remove_blocker("t", blocker).await.unwrap());
            same(blocker).await;
        }
        finish(&s, "t", "done").await;
        same("done").await;
    }
}

/// `insert_task` has one error for an id that is taken, whether or not its task has links.
#[tokio::test]
async fn inserting_a_task_that_is_there_is_no_refusal_about_its_links() {
    for (place, s) in boards("insert").await {
        assert!(make(&s, "a", &[]).await);
        assert!(make(&s, "t", &["a"]).await);
        assert!(make(&s, "alone", &[]).await);
        let before = s.snapshot().await.unwrap();
        for id in ["alone", "t", "a"] {
            let taken = s.insert_task(id, "y", 20).await;
            let name = place.name();
            assert!(
                matches!(taken, Err(Error::Backend(_))),
                "{name}, {id}: {taken:?}"
            );
        }
        assert_eq!(s.snapshot().await.unwrap(), before, "{}", place.name());
    }
}

#[tokio::test]
async fn a_task_cannot_wait_for_itself() {
    for (place, s) in boards("itself").await {
        assert!(make(&s, "a", &[]).await);
        let before = s.snapshot().await.unwrap();
        let says = "a task cannot wait for itself";
        for blockers in [&["t"][..], &["a", "t"]] {
            let refused = s.create_task(&new_task("t", blockers), 10).await;
            assert_refused(refused, "invalid", says);
        }
        let refused = s.create_task(&new_task("a", &["a"]), 10).await;
        assert_refused(refused, "invalid", says);
        assert_eq!(s.snapshot().await.unwrap(), before, "{}", place.name());
    }
}

/// The two callers of `claim_races.rs` one after the other, in both orders and again.
#[tokio::test]
async fn two_tasks_never_wait_for_each_other() {
    for (place, s) in boards("circle").await {
        for _ in 0..2 {
            for (id, blocker) in [("a", "b"), ("b", "a")] {
                let refused = s.create_task(&new_task(id, &[blocker]), 10).await;
                assert_refused(
                    refused,
                    "no_such_task",
                    &format!("there is no task {blocker}"),
                );
            }
        }
        assert!(make(&s, "a", &[]).await);
        assert!(make(&s, "b", &["a"]).await);
        assert!(!make(&s, "a", &["b"]).await);
        let links = s.snapshot().await.unwrap().links;
        assert_eq!(links, [Link::new("b", "a")], "{}", place.name());
    }
}

/// Rust's `Debug` leaves these literal, and a reader sees nothing where they are. U+2801,
/// next to the first of them, has dots to see.
#[tokio::test]
async fn a_refusal_escapes_a_blank_character_of_an_id() {
    let blank = [0x2800, 0x303f, 0x13441, 0x13442, 0x1d159, 0x1da7f, 0x1da80];
    for (place, s) in boards("blank").await {
        for code in blank {
            let id = format!("a{}b", char::from_u32(code).unwrap());
            let refused = s.create_task(&new_task("t", &[&id]), 10).await;
            let says = format!("there is no task \"a\\u{{{code:x}}}b\"");
            assert_refused(refused, "no_such_task", &says);
        }
        let refused = s.create_task(&new_task("t", &["a\u{2801}b"]), 10).await;
        assert_refused(refused, "no_such_task", "there is no task a\u{2801}b");
        assert!(
            s.snapshot().await.unwrap().links.is_empty(),
            "{}",
            place.name()
        );
    }
}

/// Up to 100 blockers, and each of them once.
#[tokio::test]
async fn the_number_of_blockers_has_an_exact_limit() {
    for (place, s) in boards("number").await {
        let ids: Vec<_> = (0..101).map(|i| format!("b{i:03}")).collect();
        let ids: Vec<_> = ids.iter().map(String::as_str).collect();
        for id in &ids {
            assert!(make(&s, id, &[]).await);
        }
        let says = "`blocked_by` must have at most 100 ids, not 101";
        let refused = s.create_task(&new_task("t101", &ids), 10).await;
        assert_refused(refused, "invalid", says);
        assert!(s.get_task("t101").await.unwrap().is_none());
        for n in [99, 100] {
            let id = format!("t{n}");
            assert!(make(&s, &id, &ids[..n]).await);
            let blockers: Vec<_> = ids[..n].iter().map(|b| (*b, "open")).collect();
            let shown = row(&id, "waiting", &blockers);
            assert_eq!(get(&s, &id).await, shown, "{}", place.name());
        }
        assert_eq!(s.snapshot().await.unwrap().links.len(), 199);
    }
}

#[tokio::test]
async fn a_blocker_that_is_named_twice_or_cannot_be_stored_is_refused() {
    for (place, s) in boards("twice").await {
        for id in ["a", "b"] {
            assert!(make(&s, id, &[]).await);
        }
        let before = s.snapshot().await.unwrap();
        for (blockers, says) in [
            (&["a", "b", "a"][..], "`blocked_by` has a twice"),
            (&["a", "b\0"], "`blocked_by` must not contain U+0000"),
        ] {
            let refused = s.create_task(&new_task("t", blockers), 10).await;
            assert_refused(refused, "invalid", says);
        }
        assert_eq!(s.snapshot().await.unwrap(), before, "{}", place.name());
    }
}

/// The longest ids there are, both in one row of the index. They look random, because
/// Postgres would make others smaller, and have no character that a refusal would escape.
#[tokio::test]
async fn a_link_between_two_ids_of_1024_bytes_is_stored() {
    let mut random = Random(7);
    let mut long = || -> String {
        let mut letter = || char::from(b'#' + u8::try_from(random.below(57)).unwrap());
        (0..1024).map(|_| letter()).collect()
    };
    let (task, blocker) = (long(), long());
    for (place, s) in boards("long").await {
        assert!(make(&s, &blocker, &[]).await);
        assert!(make(&s, &task, &[&blocker]).await);
        let shown = row(&task, "waiting", &[(&blocker, "open")]);
        assert_eq!(get(&s, &task).await, shown, "{}", place.name());

        let longer = format!("{blocker}!");
        let refused = s.create_task(&new_task("t", &[&longer]), 10).await;
        let says = format!("there is no task {}... (1025 bytes)", &longer[..100]);
        assert_refused(refused, "no_such_task", &says);
    }
}

/// Without the refusal a new task would wait for another one, or hold others up, because of
/// links that nobody gave it.
#[tokio::test]
async fn an_id_that_is_left_in_a_link_is_refused_until_the_link_is_removed() {
    let left: [(&[(&str, &str)], &str); 5] = [
        (&[("t", "a")], "t waits for a"),
        (&[("b", "t")], "b waits for t"),
        (&[("b", "t"), ("t", "a")], "b waits for t, t waits for a"),
        (
            &[
                ("b1", "t"),
                ("b2", "t"),
                ("b3", "t"),
                ("b4", "t"),
                ("t", "a"),
            ],
            "b1 waits for t, b2 waits for t, b3 waits for t, b4 waits for t, t waits for a",
        ),
        (
            &[
                ("b1", "t"),
                ("b2", "t"),
                ("b3", "t"),
                ("b4", "t"),
                ("b5", "t"),
                ("t", "a"),
            ],
            "b1 waits for t, b2 waits for t, b3 waits for t, b4 waits for t, b5 waits for t \
             and 1 more",
        ),
    ];
    for (place, s) in boards("left").await {
        assert!(make(&s, "a", &[]).await);
        for (links, named) in left {
            assert!(make(&s, "t", &[]).await);
            put(&place, &[], links).await;
            place
                .sql(&["DELETE FROM tasks WHERE id = 't'".into()])
                .await;
            let before = s.snapshot().await.unwrap();
            let says =
                format!("t is in links that a deleted task left: {named}; remove them first");
            for blockers in [&[][..], &["a"], &["gone"]] {
                let refused = s.create_task(&new_task("t", blockers), 10).await;
                assert_refused(refused, "has_links", &says);
            }
            assert_refused(s.insert_task("t", "x", 10).await, "has_links", &says);
            assert_eq!(s.snapshot().await.unwrap(), before, "{}", place.name());

            for (i, (task, blocker)) in links.iter().enumerate() {
                assert!(s.create_task(&new_task("t", &[]), 10).await.is_err(), "{i}");
                assert!(s.remove_blocker(task, blocker).await.unwrap());
            }
            s.insert_task("t", "x", 10).await.unwrap();
            assert_eq!(
                get(&s, "t").await,
                row("t", "open", &[]),
                "{}",
                place.name()
            );
            place
                .sql(&["DELETE FROM tasks WHERE id = 't'".into()])
                .await;
        }
    }
}

/// An id left in links is matched exactly, not as a pattern.
#[tokio::test]
async fn a_link_left_for_an_id_needs_its_exact_id() {
    for (place, s) in boards("left_exact").await {
        for id in ["a", "b"] {
            assert!(make(&s, id, &[]).await);
        }
        put(&place, &[], &[("T", "a"), ("t", "b")]).await;
        let says = "T is in links that a deleted task left: T waits for a; remove them first";
        match s.insert_task("T", "x", 10).await {
            Err(Error::Refused { code, message }) => {
                assert_eq!((code.as_str(), message.as_str()), ("has_links", says));
            }
            other => panic!("{}: {other:?}", place.name()),
        }
    }
}

#[tokio::test]
async fn removing_a_blocker_takes_away_one_link_and_changes_no_task() {
    for (place, s) in boards("remove").await {
        for id in ["a", "b"] {
            assert!(make(&s, id, &[]).await);
        }
        for id in ["t", "u"] {
            assert!(make(&s, id, &["a", "b"]).await);
        }
        let before = s.snapshot().await.unwrap();
        for (task, blocker) in [
            ("a", "t"),
            ("t", "t"),
            ("t", "gone"),
            ("gone", "a"),
            ("", ""),
        ] {
            assert!(!s.remove_blocker(task, blocker).await.unwrap());
        }
        assert_eq!(s.snapshot().await.unwrap(), before, "{}", place.name());

        for (blocker, state) in [("a", "waiting"), ("b", "open")] {
            assert!(s.remove_blocker("t", blocker).await.unwrap());
            assert!(!s.remove_blocker("t", blocker).await.unwrap());
            assert_eq!(get(&s, "t").await.1, state, "{}", place.name());
        }
        let after = s.snapshot().await.unwrap();
        assert_eq!(after.tasks, before.tasks, "{}", place.name());
        assert_eq!(after.links, [Link::new("u", "a"), Link::new("u", "b")]);
    }
}

/// A blocker is removed by its exact task and blocker ids, not as a pattern.
#[tokio::test]
async fn removing_a_blocker_needs_the_exact_ids() {
    for (place, s) in boards("remove_exact").await {
        for id in ["T", "B"] {
            assert!(make(&s, id, &[]).await);
        }
        put(&place, &[], &[("T", "B")]).await;
        let before = s.snapshot().await.unwrap();
        for (task, blocker) in [("t", "B"), ("T", "b"), ("T%", "B"), ("T", "B%")] {
            assert!(
                !s.remove_blocker(task, blocker).await.unwrap(),
                "{}: {task:?}, {blocker:?}",
                place.name()
            );
        }
        assert_eq!(s.snapshot().await.unwrap(), before, "{}", place.name());
        assert!(s.remove_blocker("T", "B").await.unwrap());
        assert!(s.snapshot().await.unwrap().links.is_empty());
    }
}

/// One failure would otherwise hold up the rest of the chain for good.
#[tokio::test]
async fn removing_a_failed_blocker_lets_the_task_go_on() {
    for (place, s) in boards("failed").await {
        assert!(make(&s, "a", &[]).await);
        assert!(make(&s, "t", &["a"]).await);
        finish(&s, "a", "failed").await;
        assert_eq!(get(&s, "t").await, row("t", "waiting", &[("a", "failed")]));
        assert!(s.remove_blocker("t", "a").await.unwrap());
        assert_eq!(
            get(&s, "t").await,
            row("t", "open", &[]),
            "{}",
            place.name()
        );
        finish(&s, "t", "done").await;
    }
}

/// A caller can give up on a call at any point. What it began must be there as a whole or
/// not at all, and the next call must not be held up by it.
#[tokio::test]
async fn a_creation_that_is_given_up_leaves_a_whole_task_or_nothing() {
    for (place, s) in boards("given_up").await {
        for id in ["a", "b", "c"] {
            assert!(make(&s, id, &[]).await);
        }
        let (mut whole, mut nothing) = (0, 0);
        for polls in 1.. {
            let id = format!("t{polls}");
            let new = new_task(&id, &["a", "b", "c"]);
            let finished = {
                let mut creating = std::pin::pin!(s.create_task(&new, 10));
                let mut polled = 0;
                std::future::poll_fn(|cx| {
                    polled += 1;
                    match creating.as_mut().poll(cx) {
                        Poll::Ready(made) => Poll::Ready(Some(made.unwrap().created)),
                        Poll::Pending if polled == polls => Poll::Ready(None),
                        Poll::Pending => Poll::Pending,
                    }
                })
                .await
            };
            let after = format!("after {polls} polls, {}", place.name());
            assert!(make(&s, &format!("next{polls}"), &["a"]).await, "{after}");
            match s.get_task(&id).await.unwrap() {
                Some(t) => {
                    assert_eq!(t.blocked_by.len(), 3, "{after}");
                    whole += 1;
                }
                None => nothing += 1,
            }
            let links = s.snapshot().await.unwrap().links;
            let of_it = links.iter().filter(|l| l.task == id).count();
            assert!(of_it == 0 || of_it == 3, "{after}: {of_it} links");
            if let Some(created) = finished {
                assert!(created && whole > 0, "{after}");
                break;
            }
        }
        println!("{}: {nothing} without a trace, {whole} whole", place.name());
    }
}

/// Every blocker is older than its task, so no chain of links comes back to its start.
fn assert_no_circle(links: &[Link], order: &[String], at: &str) {
    let age = |id: &str| order.iter().position(|o| o == id).unwrap();
    for l in links {
        assert!(age(&l.blocker) < age(&l.task), "{at}: {l:?}");
    }
}

/// Calls that nobody chose, each compared with what the rule says it must do.
#[tokio::test]
async fn random_calls_give_what_the_rule_says_and_never_a_circle() {
    const IDS: [&str; 8] = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let mut random = Random(0x4714);
    for (place, s) in boards("calls").await {
        let mut circles_asked = 0;
        for board in 0..6 {
            clear(&place).await;
            let (tasks, links) = (Vec::new(), Vec::new());
            let mut model = Model { tasks, links };
            let mut order: Vec<String> = Vec::new();
            for call in 0..60 {
                let at = format!("{}, board {board}, call {call}", place.name());
                let id = IDS[random.below(IDS.len())];
                let there = model.stored(id) != "missing";
                match random.below(5) {
                    0..3 => {
                        let mut blockers: Vec<&str> = IDS.to_vec();
                        blockers.retain(|b| *b != id && random.below(5) == 0);
                        let unknown = blockers.iter().any(|b| model.stored(b) == "missing");
                        circles_asked += usize::from(unknown);
                        let made = s.create_task(&new_task(id, &blockers), 10).await;
                        if !there && unknown {
                            let code = match made {
                                Err(Error::Refused { code, .. }) => code,
                                other => panic!("{at}: {other:?}"),
                            };
                            assert_eq!(code, "no_such_task", "{at}");
                        } else {
                            assert_eq!(made.unwrap().created, !there, "{at}");
                        }
                        if !there && !unknown {
                            model.tasks.push((id.into(), "open"));
                            order.push(id.into());
                            let new = blockers.iter().map(|b| (id.into(), (*b).into()));
                            model.links.extend(new);
                        }
                    }
                    3 => {
                        let blocker = IDS[random.below(IDS.len())];
                        let link = (id.to_owned(), blocker.to_owned());
                        let has = model.links.contains(&link);
                        let removed = s.remove_blocker(id, blocker).await.unwrap();
                        assert_eq!(removed, has, "{at}");
                        model.links.retain(|l| *l != link);
                    }
                    _ if model.reported(id) == "open" => {
                        let outcome = ["done", "done", "failed"][random.below(3)];
                        finish(&s, id, outcome).await;
                        let t = model.tasks.iter_mut().find(|(t, _)| t == id).unwrap();
                        t.1 = outcome;
                    }
                    _ => {}
                }
                model.tasks.sort();
                model.links.sort();
                assert_eq!(list(&s, None).await, model.seen(), "{at}");
            }
            let links = s.snapshot().await.unwrap().links;
            assert_no_circle(&links, &order, place.name());
        }
        assert!(circles_asked > 20, "{circles_asked}");
    }
}

/// Turso ends the transaction itself when the constraint fails, so the rollback fails too.
#[tokio::test]
async fn a_restore_that_cannot_roll_back_gives_the_error_that_came_first() {
    for place in Place::all("rollback") {
        if matches!(place, Place::Postgres { .. }) {
            continue;
        }
        let s = place.store().await;
        let tasks = [("a", "open"), ("b", "open"), ("t", "open")];
        put(&place, &tasks, &[("t", "a"), ("t", "b")]).await;
        let board = s.snapshot().await.unwrap();
        let one_link = "CREATE TABLE task_blockers (task TEXT NOT NULL, blocker TEXT NOT NULL,
             UNIQUE (task) ON CONFLICT ROLLBACK)";
        let changes = ["DELETE FROM tasks", "DROP TABLE task_blockers", one_link];
        place.sql(&changes.map(str::to_owned)).await;

        let failed = s.restore(&board, 10).await;
        let first = matches!(&failed, Err(Error::Backend(m)) if m.contains("UNIQUE"));
        assert!(first, "{}: {failed:?}", place.name());
    }
}
