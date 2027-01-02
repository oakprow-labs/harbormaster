//! What a call takes does not grow with the tasks that have ended, and the answers stay the
//! same (ADR 0151). Each test runs on every database in `place`.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::future::Future;
use std::time::{Duration, Instant};

use crewlog::{Db, NewTask, SCHEMA_NUMBER, Store};
use sqlx::PgConnection;

mod place;

use place::{Place, pg_connection, turso_connection, turso_texts};

/// The ended tasks of the small board.
const FEW: usize = 200;

/// How often each call is timed on the small board and on the big one, in turns, so that a
/// busy spell of the machine or its disk falls on both. The shortest time of each counts,
/// which such a spell disturbs least.
const SAMPLES: usize = 15;

/// What a call on the big board may take beside three times as long as on the small one.
const ALLOWED_MS: u64 = 10;

fn new_task(id: &str, repo: Option<&str>) -> NewTask {
    let mut new = NewTask::new(id, "x", "lead");
    new.repo = repo.map(Into::into);
    new
}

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
    // Postgres chooses its plan from what it knows of the table. A server with autovacuum
    // learns it by itself, some time after so many rows; the test does not wait for that.
    if matches!(place, Place::Postgres { .. }) {
        place.sql(&["ANALYZE tasks".into()]).await;
    }
}

/// The first column, text, of every row that `sql` gives.
async fn texts(place: &Place, sql: &'static str) -> Vec<String> {
    match place {
        Place::Turso { dir, .. } => {
            let rows = turso_texts(&turso_connection(dir).await, sql, &[0]).await;
            rows.into_iter().flatten().collect()
        }
        Place::Postgres { url, schema } => sqlx::query_scalar(sql)
            .fetch_all(&mut pg_connection(url, schema).await)
            .await
            .unwrap(),
    }
}

async fn columns(place: &Place) -> Vec<(String, String, bool)> {
    let all = place.columns().await;
    all.into_iter()
        .map(|c| (c.table, c.name, c.is_text))
        .collect()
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

async fn timed<T>(call: impl Future<Output = T>) -> Duration {
    let asked = Instant::now();
    call.await;
    asked.elapsed()
}

/// A board that grew to millions of rows is not left on the server.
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

/// A board with `ended` tasks that have ended, one repo with a limit and room, and one that
/// is full.
async fn ended_board(place: &Place, ended: usize) -> Db {
    let s = place.store().await;
    add_tasks(place, "done", ended, "'r' || (i % 50)").await;
    s.set_repo_limit("limited", Some(100)).await.unwrap();
    s.set_repo_limit("full", Some(1)).await.unwrap();
    for id in ["first", "second"] {
        s.create_task(&new_task(id, Some("full")), 0).await.unwrap();
    }
    assert!(s.claim_task_leased("first", "ann", 0, 1, 60).await.unwrap());
    s
}

/// The times of one round of the calls that must not read the tasks that have ended.
async fn time_calls(s: &Db, i: usize) -> [Duration; 5] {
    // A name that is new, so that no unfinished task of it ends the search early.
    let repo = format!("new{i}");
    let new = new_task(&format!("n{i}"), Some(&repo));
    let create = timed(async { s.create_task(&new, 0).await.unwrap() }).await;
    let new = new_task(&format!("a{i}"), None);
    let alone = timed(async { s.create_task(&new, 0).await.unwrap() }).await;
    let id = format!("c{i}");
    s.create_task(&new_task(&id, Some("limited")), 0)
        .await
        .unwrap();
    let won = async { assert!(s.claim_task_leased(&id, "ann", 0, 1, 60).await.unwrap()) };
    let claim = timed(won).await;
    let lost = async {
        let lost = s.claim_task_leased("second", "bob", 0, 1, 60).await;
        assert!(lost.unwrap_err().to_string().contains("is full"));
    };
    let refused = timed(lost).await;
    let list = timed(async { s.list_repos(1).await.unwrap() }).await;
    [create, alone, claim, refused, list]
}

/// Reading the ended tasks of the big board takes many times what each call takes on the
/// small one, on every database, so the margin is wide on a fast machine and on a slow one.
#[tokio::test]
async fn what_a_call_takes_does_not_grow_with_the_tasks_that_have_ended() {
    let mut slow = Vec::new();
    for (small, big) in timed_places("few").into_iter().zip(timed_places("many")) {
        let many = match big {
            Place::Turso { .. } => 120_000,
            Place::Postgres { .. } => 1_000_000,
        };
        let boards = [
            ended_board(&small, FEW).await,
            ended_board(&big, many).await,
        ];
        let mut least = [[Duration::MAX; 5]; 2];
        for i in 0..SAMPLES {
            for (s, least) in boards.iter().zip(&mut least) {
                for (least, took) in least.iter_mut().zip(time_calls(s, i).await) {
                    *least = (*least).min(took);
                }
            }
        }
        let calls = [
            "a create",
            "a create without a repo",
            "a claim in a repo with a limit",
            "a claim that a full repo refuses",
            "a list of the repos",
        ];
        slow.extend(grown(&big, calls, least));
        drop_schema(&big).await;
    }
    assert!(slow.is_empty(), "{slow:#?}");
}

/// A board with `open` unfinished tasks of one repo.
async fn one_repo_board(place: &Place, open: usize) -> Db {
    let s = place.store().await;
    add_tasks(place, "open", open, "'busy'").await;
    s
}

/// On Turso, asking for another repo with `<>` reads every unfinished task of the one repo,
/// also in the create of a task that has no repo.
#[tokio::test]
async fn a_create_without_a_repo_does_not_read_the_unfinished_tasks_of_a_repo() {
    let mut slow = Vec::new();
    for (small, big) in timed_places("few_open")
        .into_iter()
        .zip(timed_places("many_open"))
    {
        let many = match big {
            Place::Turso { .. } => 120_000,
            Place::Postgres { .. } => 1_000_000,
        };
        let boards = [
            one_repo_board(&small, FEW).await,
            one_repo_board(&big, many).await,
        ];
        let mut least = [[Duration::MAX; 1]; 2];
        for i in 0..SAMPLES {
            for (s, least) in boards.iter().zip(&mut least) {
                let new = new_task(&format!("a{i}"), None);
                let took = timed(async { s.create_task(&new, 0).await.unwrap() }).await;
                least[0] = least[0].min(took);
            }
        }
        slow.extend(grown(&big, ["a create without a repo"], least));
        drop_schema(&big).await;
    }
    assert!(slow.is_empty(), "{slow:#?}");
}

/// A repo on each side of the new one in byte order, and a task without a repo.
#[tokio::test]
async fn another_repo_counts_whether_its_name_sorts_before_or_after() {
    for (i, other) in [None, Some("a"), Some("z"), Some("M")]
        .into_iter()
        .enumerate()
    {
        for place in Place::all(&format!("sides{i}")) {
            let s = place.store().await;
            s.create_task(&new_task("other", other), 0).await.unwrap();
            let made = s.create_task(&new_task("t", Some("m")), 0).await.unwrap();
            let at = format!("{}: beside {other:?}", place.name());
            assert_eq!(made.new_repo, other.is_some(), "{at}");
            let made = s.create_task(&new_task("u", None), 0).await.unwrap();
            assert!(!made.new_repo, "{at}: no repo is never new");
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

/// The repos of the unfinished tasks, from the list of every task.
async fn unfinished_repos(s: &Db) -> BTreeSet<String> {
    let tasks = s.list_tasks(None).await.unwrap();
    tasks
        .into_iter()
        .filter(|t| !["done", "failed", "cancelled"].contains(&t.state.as_str()))
        .filter_map(|t| t.repo)
        .collect()
}

/// Every way a task ends or comes back, also over a new start of the store.
#[tokio::test]
async fn the_repos_agree_with_the_tasks_however_they_end_and_come_back() {
    const NAMES: [&str; 4] = ["web", "Web", "api", "org/app"];
    for place in Place::all("ends") {
        let mut s = place.store().await;
        let mut rolls = Rolls(7);
        let mut made = 0;
        for step in 0..300 {
            let tasks = s.list_tasks(None).await.unwrap();
            let task = tasks.get(rolls.below(tasks.len().max(1)));
            let at = format!("{}, step {step}", place.name());
            match (rolls.below(4), task) {
                (0, _) | (_, None) => {
                    let repo = NAMES[rolls.below(4)];
                    let before = unfinished_repos(&s).await;
                    let new = new_task(&format!("t{made}"), Some(repo));
                    let got = s.create_task(&new, 0).await.unwrap().new_repo;
                    let expected = !before.is_empty() && !before.contains(repo);
                    assert_eq!(got, expected, "{at}: {repo} beside {before:?}");
                    made += 1;
                }
                (_, Some(t)) => match t.state.as_str() {
                    "open" if rolls.below(2) == 0 => {
                        assert!(s.cancel_task(&t.id, t.version, 1).await.unwrap());
                    }
                    "open" => {
                        let won = s.claim_task_leased(&t.id, "ann", t.version, 1, 60);
                        assert!(won.await.unwrap(), "{at}");
                    }
                    "claimed" => {
                        let outcome = ["done", "failed"][rolls.below(2)];
                        let done = s.finish_task(&t.id, "ann", t.version, 2, outcome);
                        assert!(done.await.unwrap(), "{at}");
                    }
                    "failed" | "cancelled" => {
                        assert!(s.reopen_task(&t.id, t.version, 3).await.unwrap(), "{at}");
                    }
                    _ => {}
                },
            }
            if step % 100 == 99 {
                drop(s);
                s = place.store().await;
            }
            let listed = s.list_repos(5).await.unwrap();
            let listed: BTreeSet<_> = listed.into_iter().map(|r| r.repo).collect();
            assert_eq!(listed, unfinished_repos(&s).await, "{at}");
        }
        if matches!(place, Place::Turso { .. }) {
            assert_eq!(texts(&place, "PRAGMA integrity_check").await, ["ok"]);
        }
    }
}

async fn has_index(place: &Place, name: &str) -> bool {
    let sql = match place {
        Place::Turso { .. } => "SELECT name FROM sqlite_schema WHERE type = 'index'",
        Place::Postgres { .. } => {
            "SELECT indexname::text FROM pg_indexes WHERE schemaname = current_schema()"
        }
    };
    texts(place, sql).await.iter().any(|n| n == name)
}

async fn has_the_index(place: &Place) -> bool {
    has_index(place, "tasks_unfinished").await
}

/// An earlier build of this version left the same number and no index.
#[tokio::test]
async fn migrate_adds_the_index_to_a_database_that_has_the_number_and_not_the_index() {
    for place in Place::all("no_index") {
        let s = place.store().await;
        assert!(has_the_index(&place).await, "{}: a new one", place.name());
        s.create_task(&new_task("t", Some("web")), 0).await.unwrap();
        let before = s.snapshot().await.unwrap();
        let columns_before = columns(&place).await;
        place.sql(&["DROP INDEX tasks_unfinished".into()]).await;
        drop(s);

        let s = place.store().await;
        assert!(has_the_index(&place).await, "{}", place.name());
        assert_eq!(s.snapshot().await.unwrap(), before);
        assert_eq!(columns(&place).await, columns_before);
        let number = texts(&place, "SELECT CAST(version AS TEXT) FROM schema_version").await;
        assert_eq!(number, [SCHEMA_NUMBER.to_string()]);
        s.migrate().await.unwrap();
    }
}

#[tokio::test]
async fn migrate_adds_the_notes_index_to_a_database_that_has_the_number_and_not_the_index() {
    for place in Place::all("no_notes_index") {
        let s = place.store().await;
        assert!(
            has_index(&place, "notes_last_by_task").await,
            "{}: a new one",
            place.name()
        );
        s.insert_task("t", "x", 0).await.unwrap();
        let n = crewlog::Note::new("n", 1, "ann", "k", "x");
        s.insert_note_on_task(&n, "t", 1).await.unwrap();
        let before = s.list_last_notes().await.unwrap();
        let columns_before = columns(&place).await;
        place.sql(&["DROP INDEX notes_last_by_task".into()]).await;
        drop(s);

        let s = place.store().await;
        assert!(
            has_index(&place, "notes_last_by_task").await,
            "{}",
            place.name()
        );
        assert_eq!(s.list_last_notes().await.unwrap(), before);
        assert_eq!(columns(&place).await, columns_before);
        let number = texts(&place, "SELECT CAST(version AS TEXT) FROM schema_version").await;
        assert_eq!(number, [SCHEMA_NUMBER.to_string()]);
        s.migrate().await.unwrap();
    }
}

/// The ids of the 20 newest notes. A Turso store opens a connection for each such read, and
/// so does this. One of Postgres keeps them open, so there it is `postgres`.
async fn newest_ids(place: &Place, postgres: Option<&mut PgConnection>) -> Vec<String> {
    match postgres {
        None => {
            let sql = "SELECT id FROM notes ORDER BY ts DESC, id DESC LIMIT 20";
            texts(place, sql).await
        }
        Some(conn) => {
            let sql = "SELECT id FROM notes ORDER BY ts DESC, id COLLATE \"C\" DESC LIMIT 20";
            sqlx::query_scalar(sql).fetch_all(conn).await.unwrap()
        }
    }
}

/// Finding the newest notes must not mean sorting or cutting every body. The measure is a
/// search of every note for the newest ids alone, which is most of the work of the right
/// query, so the two keep their ratio on every machine. A wrong query does that work too, and
/// then sorts or cuts every body. The bodies on Turso are not ASCII, which makes that take
/// many times as long. What each query does with the bodies is tested without a clock beside
/// the stores.
#[tokio::test]
async fn the_newest_notes_take_no_longer_than_a_search_of_every_note() {
    let mut slow = Vec::new();
    for place in timed_places("newest") {
        let s = place.store().await;
        let postgres = matches!(place, Place::Postgres { .. });
        // Postgres would compress a body of one repeated character to almost nothing.
        let notes = if postgres {
            "INSERT INTO notes (id, ts, author, kind, body)
             SELECT 'n' || i, i, 'ann', 'k',
                 (SELECT string_agg(md5(i || ' ' || j), '') FROM generate_series(1, 128) j)
             FROM generate_series(1, 40000) i"
        } else {
            "WITH RECURSIVE n (i) AS
                 (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
             INSERT INTO notes (id, ts, author, kind, body)
             SELECT 'n' || i, i, 'ann', 'k', replace(hex(zeroblob(1024)), '0', char(233)) FROM n"
        };
        place.sql(&[notes.into()]).await;
        if postgres {
            place.sql(&["ANALYZE notes".into()]).await;
        }
        let count = if postgres { 40_000 } else { 2_000 };
        assert_eq!(s.count_notes().await.unwrap(), count);
        let expected: Vec<_> = (0..20).map(|i| format!("n{}", count - i)).collect();
        let mut conn = match &place {
            Place::Turso { .. } => None,
            Place::Postgres { url, schema } => Some(pg_connection(url, schema).await),
        };
        let mut least = [Duration::MAX; 2];
        for _ in 0..SAMPLES {
            let measure = timed(async {
                assert_eq!(newest_ids(&place, conn.as_mut()).await, expected);
            });
            least[0] = least[0].min(measure.await);
            let newest = timed(async {
                let got = s.list_recent_notes(&Default::default()).await.unwrap();
                assert!(got.iter().map(|n| &n.id).eq(&expected));
            });
            least[1] = least[1].min(newest.await);
        }
        let [measure, newest] = least;
        println!("{}: measure {measure:?}, newest {newest:?}", place.name());
        slow.extend(grown(&place, ["list_recent_notes"], [[measure], [newest]]));
        drop_schema(&place).await;
    }
    assert!(slow.is_empty(), "{slow:#?}");
}

/// Letters and digits that no index can make shorter, and `n` picks which.
fn long_id(mut n: u32) -> String {
    let mut next = || {
        n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        char::from_digit((n >> 24) % 36, 36).unwrap()
    };
    (0..2_600).map(|_| next()).collect()
}

/// An older build took a longer id than a new one may have, and what is stored stays
/// (ADR 0060). Two such ids are too long for one entry of an index on Postgres.
#[tokio::test]
async fn migrate_and_the_last_notes_take_old_ids_that_are_too_long_for_one_entry() {
    for place in Place::all("long_ids") {
        let s = place.store().await;
        let insert = |table: &str, id: &str, rest: &str| match table {
            "tasks" => format!(
                "INSERT INTO tasks (id, title, state, version) VALUES ('{id}', 'x', 'open', 0)"
            ),
            _ => format!(
                "INSERT INTO notes (id, ts, author, kind, body, task)
                 VALUES ('{id}', 5, 'ann', 'k', 'b', '{rest}')"
            ),
        };
        // They differ only at the end, and so do the notes, which are of one second.
        let [t1, t2] = ["1", "2"].map(|end| long_id(1) + end);
        let [low, high] = ["B", "a"].map(|end| long_id(2) + end);
        let other = long_id(3);
        place
            .sql(&[
                "DROP INDEX notes_last_by_task".into(),
                insert("tasks", &t1, ""),
                insert("tasks", &t2, ""),
                insert("notes", &low, &t1),
                insert("notes", &high, &t1),
                insert("notes", &other, &t2),
            ])
            .await;
        s.migrate().await.unwrap();
        assert!(
            has_index(&place, "notes_last_by_task").await,
            "{}",
            place.name()
        );
        let got = s.list_last_notes().await.unwrap();
        let mut expected = [(&high, &t1), (&other, &t2)];
        expected.sort_unstable_by(|a, b| b.cmp(a));
        let got: Vec<_> = got
            .iter()
            .map(|n| (&n.id, n.task.as_ref().unwrap()))
            .collect();
        assert_eq!(got, expected, "{}", place.name());
        drop_schema(&place).await;
    }
}

/// Whoever asks while notes are written gets one note of the task, and never an older one
/// than before.
#[tokio::test]
async fn two_callers_get_the_last_note_while_notes_are_written() {
    const WRITTEN: i64 = 30;
    for place in Place::all("last_at_once") {
        let s = place.store().await;
        s.insert_task("t", "x", 0).await.unwrap();
        let all_written = Cell::new(false);
        let write = async {
            for ts in 1..=WRITTEN {
                let note = crewlog::Note::new(format!("n{ts}"), ts, "ann", "k", "b");
                s.insert_note_on_task(&note, "t", ts).await.unwrap();
            }
            all_written.set(true);
        };
        let read = async || {
            let mut last = 0;
            loop {
                let asked_after_the_last = all_written.get();
                let got = s.list_last_notes().await.unwrap();
                assert!(got.len() <= 1, "{}: {got:?}", place.name());
                let ts = got.first().map_or(0, |n| n.ts);
                assert!(ts >= last, "{}: {last}, then {ts}", place.name());
                last = ts;
                if asked_after_the_last {
                    assert_eq!(last, WRITTEN, "{}: the last note is missing", place.name());
                    break;
                }
                tokio::task::yield_now().await;
            }
        };
        tokio::join!(write, read(), read());
        drop_schema(&place).await;
    }
}
