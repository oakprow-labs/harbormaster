//! Tasks that wait for other tasks (ADR 0067). Each test runs on every database in `place`.

use crewlog::{Db, Error, Link, NewTask, Store, Task};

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
        for (id, word) in [("for-pc", "not_for_you"), ("in-web", "repo_full")] {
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
            let clear = ["DELETE FROM tasks", "DELETE FROM task_blockers"];
            place.sql(&clear.map(str::to_owned)).await;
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
