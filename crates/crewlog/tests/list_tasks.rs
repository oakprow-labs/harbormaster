//! `list_tasks` gives what a plain reading of the rows and links gives, in the database's
//! order of the ids, and what it takes does not grow with the tasks that are not asked for.
//! A create does not grow with the unfinished tasks either. Each test runs on every database
//! in `place`.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewlog::{Db, NewTask, Snapshot, Store, Task};

mod place;

use place::{Place, pg_connection, turso_connection, turso_texts};

const FILTERS: [Option<&str>; 8] = [
    None,
    Some("open"),
    Some("waiting"),
    Some("claimed"),
    Some("done"),
    Some("failed"),
    Some("cancelled"),
    Some("unknown"),
];

/// Ids whose order differs between bytes and a collation.
const PREFIXES: [&str; 4] = ["a", "B", "a-", "A_"];

const REPOS: [Option<&str>; 4] = [None, Some("web"), Some("Web"), Some("")];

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

/// The first column, text, of every row that `sql` gives.
async fn texts(place: &Place, sql: &'static str) -> Vec<String> {
    match place {
        Place::Turso { dir, .. } => {
            let rows = turso_texts(&turso_connection(dir).await, sql, &[0]).await;
            rows.into_iter().map(|mut r| r.remove(0)).collect()
        }
        Place::Postgres { url, schema } => sqlx::query_scalar(sql)
            .fetch_all(&mut pg_connection(url, schema).await)
            .await
            .unwrap(),
    }
}

/// A task, then the id and state of each of its blockers, which a test cannot put in one.
type Seen = (Task, Vec<(String, String)>);

fn view(mut task: Task) -> Seen {
    let blockers = std::mem::take(&mut task.blocked_by);
    (
        task,
        blockers.into_iter().map(|b| (b.id, b.state)).collect(),
    )
}

/// What a reader sees of every task, worked out from the rows and links as they are stored.
fn seen(board: &Snapshot, order: &[String]) -> Vec<Seen> {
    let stored: HashMap<&str, &Task> = board.tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let blockers = |id: &str| {
        let links = board.links.iter().filter(|l| l.task == id);
        let mut ids: Vec<String> = links.map(|l| l.blocker.clone()).collect();
        ids.sort();
        ids
    };
    let state = |id: &str| {
        let Some(task) = stored.get(id) else {
            return "missing".to_owned();
        };
        let done = |b: &String| stored.get(b.as_str()).is_some_and(|t| t.state == "done");
        if task.state == "open" && !blockers(id).iter().all(done) {
            return "waiting".to_owned();
        }
        task.state.clone()
    };
    order
        .iter()
        .map(|id| {
            let mut task = stored[id.as_str()].clone();
            task.state = state(id);
            task.brief = None;
            let blockers = blockers(id).into_iter();
            (task, blockers.map(|b| (b.clone(), state(&b))).collect())
        })
        .collect()
}

async fn check(place: &Place, s: &Db, at: &str) {
    let order = texts(place, "SELECT id FROM tasks ORDER BY id").await;
    let all = seen(&s.snapshot().await.unwrap(), &order);
    for filter in FILTERS {
        let mut expected = all.clone();
        expected.retain(|(t, _)| filter.is_none_or(|f| t.state == f));
        let listed = s.list_tasks(filter).await.unwrap();
        let listed: Vec<_> = listed.into_iter().map(view).collect();
        assert_eq!(listed, expected, "{}: {at}: {filter:?}", place.name());
    }
    for task in all {
        let mut got = s.get_task(&task.0.id).await.unwrap().unwrap();
        got.brief = None;
        assert_eq!(view(got), task, "{}: {at}", place.name());
    }
}

/// One call that changes the board, or one change by hand.
async fn step(place: &Place, s: &Db, rolls: &mut Rolls, ids: &mut Vec<String>) {
    let pick = |rolls: &mut Rolls, ids: &[String]| ids.get(rolls.below(ids.len().max(1))).cloned();
    let kind = rolls.below(16);
    let task = match pick(rolls, ids) {
        Some(id) => s.get_task(&id).await.unwrap(),
        None => None,
    };
    let Some(t) = task.filter(|_| kind > 3) else {
        let id = format!("{}{}", PREFIXES[rolls.below(4)], ids.len());
        let mut new = NewTask::new(&id, "x", "lead");
        new.repo = REPOS[rolls.below(3)].map(Into::into);
        new.assignee = [None, Some("ann"), Some("bob")][rolls.below(3)].map(Into::into);
        new.brief = [None, Some("why")][rolls.below(2)].map(Into::into);
        for _ in 0..rolls.below(4) {
            if let Some(b) = pick(rolls, ids).filter(|b| !new.blocked_by.contains(b)) {
                new.blocked_by.push(b);
            }
        }
        // A blocker that was deleted refuses the create.
        if s.create_task(&new, 1).await.is_ok() {
            ids.push(id);
        }
        return;
    };
    // Many of these lose or are refused, which changes nothing.
    match kind {
        4..=6 => drop(s.claim_task_leased(&t.id, "ann", t.version, 2, 60).await),
        7 | 8 => drop(s.finish_task(&t.id, "ann", t.version, 3, "done").await),
        9 => drop(s.finish_task(&t.id, "ann", t.version, 3, "failed").await),
        10 => drop(s.release_task(&t.id, "ann", t.version, 3).await),
        11 => drop(s.cancel_task(&t.id, t.version, 3).await),
        12 => drop(s.reopen_task(&t.id, t.version, 4).await),
        13 => {
            if let Some(b) = t.blocked_by.first() {
                s.remove_blocker(&t.id, &b.id).await.unwrap();
            }
        }
        14 => {
            let repo = ["web", "Web"][rolls.below(2)];
            let limit = [None, Some(1), Some(5)][rolls.below(3)];
            s.set_repo_limit(repo, limit).await.unwrap();
        }
        _ if rolls.below(2) == 0 => {
            let sql = format!("DELETE FROM tasks WHERE id = '{}'", t.id);
            place.sql(&[sql]).await;
        }
        // No build stores this word, and a list still has to say what a row has.
        _ => {
            let sql = format!("UPDATE tasks SET state = 'waiting' WHERE id = '{}'", t.id);
            place.sql(&[sql]).await;
        }
    }
}

#[tokio::test]
async fn every_filter_agrees_with_the_rows_and_links_of_random_boards() {
    for seed in 0..3 {
        for place in Place::all(&format!("model{seed}")) {
            let s = place.store().await;
            let mut rolls = Rolls(seed);
            let mut ids = Vec::new();
            for i in 0..=160 {
                step(&place, &s, &mut rolls, &mut ids).await;
                if i % 40 == 0 {
                    check(&place, &s, &format!("seed {seed}, step {i}")).await;
                }
            }
        }
    }
}

/// The ended tasks of the small board.
const FEW: usize = 200;

/// What a call on the big board may take beside three times as long as on the small one.
const ALLOWED_MS: u64 = 10;

/// How often each call is timed on the small board and on the big one, in turns, so that a
/// busy spell of the machine or its disk falls on both. The shortest time of each counts,
/// which such a spell disturbs least.
const SAMPLES: usize = 15;

/// Adds `count` tasks in `state`, each with the repo that the SQL `repo` gives for its
/// number `i`.
async fn add_tasks(place: &Place, state: &str, count: usize, repo: &str) {
    let rows = match place {
        Place::Turso { .. } => format!(
            "WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {count})
             SELECT '{state}' || i, 'x', '{state}', 0, {repo} FROM n"
        ),
        Place::Postgres { .. } => format!(
            "SELECT '{state}' || i, 'x', '{state}', 0, {repo}
             FROM generate_series(1, {count}) i"
        ),
    };
    let insert = format!("INSERT INTO tasks (id, title, state, version, repo) {rows}");
    place.sql(&[insert]).await;
    // As in `big_board.rs`: Postgres chooses its plan from what it knows of the table.
    if matches!(place, Place::Postgres { .. }) {
        place.sql(&["ANALYZE tasks".into()]).await;
    }
}

async fn drop_schema(place: &Place) {
    if let Place::Postgres { schema, .. } = place {
        place.sql(&[format!("DROP SCHEMA {schema} CASCADE")]).await;
    }
}

/// Each call that is slow on the big board beside the small one. `least` has the shortest
/// times of each call, on the small board and on the big one.
fn grown<const N: usize>(
    place: &Place,
    calls: [&str; N],
    least: [[Duration; N]; 2],
) -> Vec<String> {
    let [few, many] = least;
    let calls = calls.into_iter().zip(few.into_iter().zip(many));
    calls
        .filter(|(_, (few, many))| *many > *few * 3 + Duration::from_millis(ALLOWED_MS))
        .map(|(call, (few, many))| format!("{}: {call}: {few:?}, then {many:?}", place.name()))
        .collect()
}

/// A board with `ended` tasks that have ended, each but the first of its state with a link,
/// and a few that have not.
async fn list_board(place: &Place, ended: usize) -> Db {
    let s = place.store().await;
    for state in ["done", "failed", "cancelled"] {
        add_tasks(place, state, ended / 3, "'r' || (i % 50)").await;
    }
    add_tasks(place, "open", 10, "'web'").await;
    add_tasks(place, "claimed", 10, "NULL").await;
    let links = "INSERT INTO task_blockers (task, blocker)
        SELECT id, state || '1' FROM tasks
        WHERE state IN ('done', 'failed', 'cancelled') AND id <> state || '1'";
    place.sql(&[links.into()]).await;
    if matches!(place, Place::Postgres { .. }) {
        place.sql(&["ANALYZE task_blockers".into()]).await;
    }
    let mut new = NewTask::new("held", "x", "lead");
    new.blocked_by = vec!["open1".into()];
    s.create_task(&new, 0).await.unwrap();
    s
}

#[tokio::test]
async fn a_list_of_unfinished_tasks_does_not_grow_with_the_tasks_that_have_ended() {
    const LISTS: [(&str, usize); 3] = [("open", 10), ("claimed", 10), ("waiting", 1)];
    let mut slow = Vec::new();
    for (small, big) in timed_places("few_ended")
        .into_iter()
        .zip(timed_places("many_ended"))
    {
        let many = match big {
            Place::Turso { .. } => 30_000,
            Place::Postgres { .. } => 200_000,
        };
        let boards = [list_board(&small, FEW).await, list_board(&big, many).await];
        let mut least = [[Duration::MAX; 3]; 2];
        for _ in 0..SAMPLES {
            for (call, (state, count)) in LISTS.into_iter().enumerate() {
                for (s, least) in boards.iter().zip(&mut least) {
                    let list = async { s.list_tasks(Some(state)).await.unwrap() };
                    let (took, listed) = timed(list).await;
                    assert_eq!(listed.len(), count);
                    least[call] = least[call].min(took);
                }
            }
        }
        let calls = [
            "a list of the open tasks",
            "a list of the claimed tasks",
            "a list of the waiting tasks",
        ];
        slow.extend(grown(&big, calls, least));
        drop_schema(&big).await;
    }
    assert!(slow.is_empty(), "{slow:#?}");
}

/// A board with `open` unfinished tasks of one repo.
async fn busy_board(place: &Place, open: usize) -> Db {
    let s = place.store().await;
    add_tasks(place, "open", open, "'busy'").await;
    s
}

/// How long a create takes, which has to say `new_repo`.
async fn time_create(s: &Db, id: String, repo: String, new_repo: bool) -> Duration {
    let mut new = NewTask::new(id, "x", "lead");
    new.repo = Some(repo);
    let (took, made) = timed(async { s.create_task(&new, 0).await.unwrap() }).await;
    assert_eq!(made.new_repo, new_repo);
    took
}

/// Postgres still reads them all for a new repo beside one that holds nearly every task, in
/// about 2 ms here (ADR 0151). Its board shows only what is much slower than that.
#[tokio::test]
async fn a_create_does_not_read_every_unfinished_task() {
    let mut slow = Vec::new();
    for (small, big) in timed_places("few_busy")
        .into_iter()
        .zip(timed_places("many_busy"))
    {
        let many = match big {
            Place::Turso { .. } => 120_000,
            Place::Postgres { .. } => 40_000,
        };
        let boards = [busy_board(&small, FEW).await, busy_board(&big, many).await];
        let mut least = [[Duration::MAX; 2]; 2];
        for i in 0..SAMPLES {
            for (s, least) in boards.iter().zip(&mut least) {
                let there = time_create(s, format!("a{i}"), "busy".into(), false).await;
                let new = time_create(s, format!("b{i}"), format!("new{i}"), true).await;
                *least = [least[0].min(there), least[1].min(new)];
            }
        }
        let calls = ["a create in the repo", "a create in a new repo"];
        slow.extend(grown(&big, calls, least));
        drop_schema(&big).await;
    }
    assert!(slow.is_empty(), "{slow:#?}");
}

/// The databases of `Place::all`, for timing. By default Postgres starts to read a big table
/// where the last read stopped, and reads it with several workers. A call that reads the
/// whole table could then have one short time by luck.
fn timed_places(test: &str) -> Vec<Place> {
    let mut places = Place::all(test);
    for place in &mut places {
        if let Place::Postgres { url, .. } = place {
            url.push(if url.contains('?') { '&' } else { '?' });
            url.push_str("options[synchronize_seqscans]=off");
            url.push_str("&options[max_parallel_workers_per_gather]=0");
        }
    }
    places
}

async fn timed<T>(call: impl Future<Output = T>) -> (Duration, T) {
    let asked = Instant::now();
    let got = call.await;
    (asked.elapsed(), got)
}

/// A list of every task has to read every task, so it is held against a plain read of the
/// same rows. Postgres is left out: there nearly all of either is the decoding of the rows.
#[tokio::test]
async fn a_list_of_every_task_takes_little_more_than_reading_the_rows() {
    let mut slow = Vec::new();
    for place in Place::all("every") {
        let Place::Turso { dir, .. } = &place else {
            continue;
        };
        let s = place.store().await;
        add_tasks(&place, "done", 20_000, "'web'").await;
        let conn = turso_connection(dir).await;
        // The columns a list reads, with the two that are read back first.
        let mut columns = place.columns().await;
        columns.retain(|c| c.table == "tasks" && c.name != "brief");
        columns.sort_by_key(|c| !(c.is_text && ["id", "title"].contains(&c.name.as_str())));
        let names: Vec<_> = columns.into_iter().map(|c| c.name).collect();
        let sql = format!("SELECT {} FROM tasks ORDER BY id", names.join(", "));
        let sql = &*sql.leak();
        let [mut plain, mut list] = [Duration::MAX; 2];
        for _ in 0..SAMPLES {
            let read = async { turso_texts(&conn, sql, &[0, 1]).await };
            plain = plain.min(timed(read).await.0);
            list = list.min(timed(async { s.list_tasks(None).await.unwrap() }).await.0);
        }
        if list > plain * 3 / 2 {
            slow.push(format!(
                "{}: {list:?}, a plain read {plain:?}",
                place.name()
            ));
        }
    }
    assert!(slow.is_empty(), "{slow:#?}");
}

/// Creates that are all asked for at once, and how many of them said that their repo is new.
async fn new_repos_at_once(s: &Arc<Db>, repo: fn(usize) -> String, from: usize) -> usize {
    let calls: Vec<_> = (from..from + 12)
        .map(|i| {
            let s = Arc::clone(s);
            tokio::spawn(async move {
                let mut new = NewTask::new(format!("t{i}"), "x", "lead");
                new.repo = Some(repo(i));
                s.create_task(&new, 0).await.unwrap().new_repo
            })
        })
        .collect();
    let mut new = 0;
    for call in calls {
        new += usize::from(call.await.unwrap());
    }
    new
}

/// A Turso store does one write at a time, as the server's writer queue asks for them, so
/// exactly one create can be first. On Postgres two creates at once do not see each other,
/// so there only the bounds hold.
#[tokio::test]
async fn creates_at_once_still_say_which_repo_is_new() {
    for place in Place::all("at_once") {
        let s = Arc::new(place.store().await);
        let one_at_a_time = matches!(place, Place::Turso { .. });
        let name = place.name();
        let mut other = NewTask::new("other", "x", "lead");
        other.repo = Some("web".into());
        s.create_task(&other, 0).await.unwrap();
        let same = new_repos_at_once(&s, |_| "m".into(), 0).await;
        assert!(same == 1 || !one_at_a_time && same > 0, "{name}: {same}");
        let each = new_repos_at_once(&s, |i| format!("r{i}"), 100).await;
        assert_eq!(each, 12, "{name}");
        let there = new_repos_at_once(&s, |_| "web".into(), 200).await;
        assert_eq!(there, 0, "{name}");
    }
}
