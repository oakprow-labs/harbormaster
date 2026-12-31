//! A read of many rows on Postgres gives way again and again, so it holds up nobody else on
//! the runtime (ADR 0089).

use std::fmt::Debug;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::Thread;
use std::time::Duration;

use crewlog::{FailureFilter, LessonFilter, PgStore, Store};
use sqlx::postgres::PgConnectOptions;
use sqlx::{AssertSqlSafe, ConnectOptions, Connection, Executor};

/// The rows in each table that grows with the board.
const ROWS: usize = 20_000;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A schema of the test's own, or `None` without a server, as in `pg_store.rs`.
fn url_and_schema() -> Option<(String, String)> {
    let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
        return None;
    };
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    Some((url, format!("long_{}_{n}", std::process::id())))
}

async fn sql(url: &str, statements: &str) {
    let opts: PgConnectOptions = url.parse().unwrap();
    let mut conn = opts.connect().await.unwrap();
    conn.execute(AssertSqlSafe(statements)).await.unwrap();
    conn.close().await.unwrap();
}

/// Fails unless `read` gives `rows` rows in turns of about 128. Each poll takes a millisecond
/// longer, so that Postgres is always ahead: a read that only waits for Postgres then finds
/// many rows each time and needs few polls.
async fn assert_in_turns<T, E: Debug>(
    name: &str,
    rows: usize,
    read: impl Future<Output = Result<T, E>>,
    len: impl Fn(&T) -> usize,
) {
    let mut read = pin!(read);
    let mut polls = 0;
    let answer = poll_fn(|cx| {
        polls += 1;
        std::thread::sleep(Duration::from_millis(1));
        read.as_mut().poll(cx)
    });
    assert_eq!(len(&answer.await.unwrap()), rows, "{name}");
    eprintln!("{name}: {polls} polls for {rows} rows");
    assert!(
        (rows / 128..rows / 2).contains(&polls),
        "{name}: {polls} polls for {rows} rows"
    );
}

/// Counts how often a read gives way: only then does it wake its own waker while it is
/// polled. Postgres wakes it from a thread of the runtime.
struct GaveWay {
    reader: Thread,
    times: AtomicUsize,
}

impl Wake for GaveWay {
    fn wake(self: Arc<Self>) {
        if std::thread::current().id() == self.reader.id() {
            self.times.fetch_add(1, Ordering::SeqCst);
        }
        self.reader.unpark();
    }
}

/// What `read` gives, and how often it gave way. The caller is on no thread of the runtime.
fn count_turns<T>(read: impl Future<Output = T>) -> (T, usize) {
    let gave_way = Arc::new(GaveWay {
        reader: std::thread::current(),
        times: AtomicUsize::new(0),
    });
    let waker = Waker::from(Arc::clone(&gave_way));
    let mut read = pin!(read);
    loop {
        if let Poll::Ready(got) = read.as_mut().poll(&mut Context::from_waker(&waker)) {
            return (got, gave_way.times.load(Ordering::SeqCst));
        }
        std::thread::park();
    }
}

#[tokio::test]
async fn a_read_of_many_rows_gives_way_between_them() {
    let Some((url, schema)) = url_and_schema() else {
        return;
    };
    let s = PgStore::open_in_schema(&url, &schema).await.unwrap();
    s.migrate().await.unwrap();
    let many = format!("generate_series(1, {ROWS}) i");
    let fill = format!(
        "SET search_path = {schema};
         INSERT INTO tasks (id, title, state, version) SELECT 't' || i, 'x', 'open', 0 FROM {many};
         INSERT INTO notes (id, ts, author, kind, body, task)
           SELECT 'n' || i, i, 'ann', 'k', 'word', 't1' FROM {many};
         INSERT INTO task_blockers (task, blocker) SELECT 'a' || i, 'b' FROM {many};
         INSERT INTO task_ends (task, version, state) SELECT 't' || i, 1, 'done' FROM {many};
         INSERT INTO repo_limits (repo, max_claims) SELECT 'r' || i, 1 FROM {many};"
    );
    sql(&url, &fill).await;

    assert_in_turns("list_tasks", ROWS, s.list_tasks(None), Vec::len).await;
    assert_in_turns("list_notes", ROWS, s.list_notes("t1"), Vec::len).await;
    assert_in_turns("search_notes", ROWS, s.search_notes("word"), Vec::len).await;
    // All five tables have to give way to reach this many polls.
    assert_in_turns("snapshot", 5 * ROWS, s.snapshot(), |b| {
        b.tasks.len() + b.notes.len() + b.links.len() + b.task_ends.len() + b.repo_limits.len()
    })
    .await;
    let spread = format!("UPDATE {schema}.notes SET task = 't' || ts");
    sql(&url, &spread).await;
    assert_in_turns("list_last_notes", ROWS, s.list_last_notes(), Vec::len).await;
    // The links come with their tasks, and these have none.
    let taken = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&taken);
    let take = move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    };
    assert_in_turns("snapshot_rows", 4 * ROWS, s.snapshot_rows(take), |()| {
        taken.load(Ordering::SeqCst)
    })
    .await;

    sql(&url, &format!("DROP SCHEMA {schema} CASCADE")).await;
}

#[tokio::test]
async fn failure_memory_reads_give_way_between_rows() {
    let Some((url, schema)) = url_and_schema() else {
        return;
    };
    let s = PgStore::open_in_schema(&url, &schema).await.unwrap();
    s.migrate().await.unwrap();
    let many = format!("generate_series(1, {ROWS}) i");
    let fill = format!(
        "SET search_path = {schema};
         INSERT INTO failures (id, task, claim_version, kind, author, ts, start_commit,
           fingerprint, summary, files, parent)
           SELECT 'f' || i, 't1', 1, 'k', 'ann', i, '', '', 'x', '[]', NULL FROM {many};
         INSERT INTO failure_events (id, failure, ts, what, author, result)
           SELECT 'e' || i, 'f1', i, 'solved', 'ann', '' FROM {many};
         INSERT INTO lessons (id, failure, repo, paths, text, state, times_shown,
           times_failed_after, test)
           SELECT 'l' || i, 'f1', 'web', '[\"a\"]', 'x', 'new', 0, 0, NULL FROM {many};"
    );
    sql(&url, &fill).await;

    assert_in_turns("list_failures", ROWS, s.list_failures(), Vec::len).await;
    assert_in_turns(
        "list_failure_events",
        ROWS,
        s.list_failure_events("f1"),
        Vec::len,
    )
    .await;
    assert_in_turns("list_lessons", ROWS, s.list_lessons(), Vec::len).await;
    // It gives way for the lessons it reads, though it keeps none of them.
    let mut filter = LessonFilter::new("web");
    filter.paths = vec!["missing".into()];
    let none = s.list_lessons_for(&filter);
    assert_in_turns("list_lessons_for", ROWS, none, |kept| {
        assert!(kept.is_empty());
        ROWS
    })
    .await;

    sql(&url, &format!("DROP SCHEMA {schema} CASCADE")).await;
}

/// At most 200 rows, too few to tell a turn from a wait for Postgres by the number of polls.
#[test]
fn the_newest_failures_give_way_between_rows() {
    let Some((url, schema)) = url_and_schema() else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let s = runtime.block_on(async {
        let s = PgStore::open_in_schema(&url, &schema).await.unwrap();
        s.migrate().await.unwrap();
        let fill = format!(
            "INSERT INTO {schema}.failures (id, task, claim_version, kind, author, ts,
               start_commit, fingerprint, summary, files, parent)
               SELECT 'f' || i, 't1', 1, 'k', 'ann', i, '', '', 'x', '[]', NULL
               FROM generate_series(1, 200) i"
        );
        sql(&url, &fill).await;
        s
    });
    let _inside = runtime.enter();
    for (rows, turns) in [(127, 0), (128, 1), (200, 1)] {
        let mut filter = FailureFilter::default();
        filter.limit = Some(rows);
        let (newest, gave_way) = count_turns(s.list_recent_failures(&filter));
        assert_eq!(newest.unwrap().len() as i64, rows);
        assert_eq!(gave_way, turns, "{rows} rows");
    }

    let drop_schema = format!("DROP SCHEMA {schema} CASCADE");
    runtime.block_on(sql(&url, &drop_schema));
}
