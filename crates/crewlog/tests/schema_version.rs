//! The schema number: written by `migrate`, and a newer one is refused. The Postgres
//! half needs `HARBORMASTER_TEST_PG_URL`, as `pg_store.rs` does.

use std::sync::atomic::{AtomicU32, Ordering};

use crewlog::{Error, Note, PgStore, Store, TursoStore};
use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{AssertSqlSafe, ConnectOptions, Row};

/// The number this build writes, spelled out so that a change to it is noticed.
const CURRENT: i64 = 2;

/// What `0.1.0-alpha.1` creates on Turso. `0.2.0-alpha.1` creates the same.
const ALPHA_TURSO: [&str; 2] = [
    "CREATE TABLE notes (id TEXT PRIMARY KEY, ts INTEGER NOT NULL, author TEXT NOT NULL,
     kind TEXT NOT NULL, body TEXT NOT NULL)",
    "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL, state TEXT NOT NULL,
     owner TEXT, version INTEGER NOT NULL, lease_until INTEGER)",
];

/// The same on Postgres.
const ALPHA_PG: [&str; 2] = [
    "CREATE TABLE notes (id TEXT PRIMARY KEY, ts BIGINT NOT NULL, author TEXT NOT NULL,
     kind TEXT NOT NULL, body TEXT NOT NULL)",
    "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL, state TEXT NOT NULL,
     owner TEXT, version BIGINT NOT NULL, lease_until BIGINT)",
];

const ALPHA_ROWS: [&str; 2] = [
    "INSERT INTO notes VALUES ('n1', 7, 'ann', 'decision', 'keep me'), ('n2', 8, 'bob', '', '')",
    "INSERT INTO tasks VALUES ('t1', 'open', 'open', NULL, 0, NULL),
     ('t2', 'held', 'claimed', 'ann', 1, NULL), ('t3', 'leased', 'claimed', 'bob', 3, 500),
     ('t4', 'over', 'done', 'ann', 2, NULL)",
];

/// Tables a newer build might leave: one is missing and one has other columns, so any
/// repair by this build shows.
const NEWER_TASKS: &str = "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL)";
const VERSION_TABLE: &str =
    "CREATE TABLE schema_version (id INTEGER PRIMARY KEY, version BIGINT NOT NULL)";

/// Nothing, or what a database at number 1 has besides the tables above.
const NUMBERS: [&[&str]; 2] = [
    &[],
    &[VERSION_TABLE, "INSERT INTO schema_version VALUES (1, 1)"],
];

/// The columns of number 2 that no operation writes yet.
const FILL: &str = "UPDATE tasks SET repo = 'org/app', assignee = 'pc', created_by = 'lead',
     brief = 'do this' WHERE id = 't1'";

static NEXT: AtomicU32 = AtomicU32::new(0);

fn unique(name: &str) -> String {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    format!("sv_{name}_{}_{n}", std::process::id())
}

async fn alpha_rows_are_all_there<S: Store>(s: &S) {
    let notes = [
        Note::new("n1", 7, "ann", "decision", "keep me"),
        Note::new("n2", 8, "bob", "", ""),
    ];
    assert_eq!(s.search_notes("").await.unwrap(), notes);
    let tasks: Vec<_> = s
        .list_tasks(None)
        .await
        .unwrap()
        .into_iter()
        .map(|t| (t.id, t.title, t.state, t.owner, t.version, t.lease_until))
        .collect();
    let row = |id: &str, title: &str, state: &str, owner: Option<&str>, version, lease| {
        let owner = owner.map(str::to_owned);
        (id.into(), title.into(), state.into(), owner, version, lease)
    };
    assert_eq!(
        tasks,
        [
            row("t1", "open", "open", None, 0, None),
            row("t2", "held", "claimed", Some("ann"), 1, None),
            row("t3", "leased", "claimed", Some("bob"), 3, Some(500)),
            row("t4", "over", "done", Some("ann"), 2, None),
        ]
    );
}

/// Rows from before the upgrade have no times, and get one when they next change.
async fn old_tasks_get_a_time_when_they_change<S: Store>(s: &S) {
    let tasks = s.list_tasks(None).await.unwrap();
    for t in &tasks {
        assert_eq!((t.created_at, t.updated_at), (None, None), "{}", t.id);
    }
    assert!(s.renew_lease("t3", "bob", 3, 499, 1).await.unwrap());
    let renewed = s.get_task("t3").await.unwrap().unwrap();
    assert_eq!((renewed.lease_until, renewed.updated_at), (Some(500), None));
    assert!(s.finish_task("t2", "ann", 1, 600, "done").await.unwrap());
    let done = s.get_task("t2").await.unwrap().unwrap();
    assert_eq!((done.created_at, done.updated_at), (None, Some(600)));
}

/// Expects a database in which `FILL` has run.
async fn every_column_is_read<S: Store>(s: &S) {
    let t = s.get_task("t1").await.unwrap().unwrap();
    let text = |v: &str| Some(v.to_owned());
    assert_eq!(
        (&t.repo, &t.assignee, &t.created_by, &t.brief),
        (
            &text("org/app"),
            &text("pc"),
            &text("lead"),
            &text("do this")
        )
    );
    let mut listed = t;
    listed.brief = None;
    assert_eq!(s.list_tasks(Some("open")).await.unwrap(), [listed]);
}

fn assert_too_new(result: Result<(), Error>, found: i64) {
    let e = result.expect_err("a newer database must be refused");
    assert!(matches!(e, Error::Unsupported(_)), "{e:?}");
    let expected = format!(
        "not supported: this database has schema {found}; \
         this harbormaster knows up to {CURRENT}; use a newer one"
    );
    assert_eq!(e.to_string(), expected);
}

struct TursoFile {
    dir: std::path::PathBuf,
    mvcc: bool,
}

impl TursoFile {
    fn both(name: &str) -> [Self; 2] {
        [false, true].map(|mvcc| {
            let dir = std::env::temp_dir().join(unique(name));
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir, mvcc }
        })
    }

    fn path(&self) -> String {
        self.dir.join("crew.db").display().to_string()
    }

    async fn store(&self) -> TursoStore {
        let path = self.path();
        if self.mvcc {
            TursoStore::open_mvcc(&path).await.unwrap()
        } else {
            TursoStore::open(&path).await.unwrap()
        }
    }

    async fn sql(&self, statements: &[&str]) {
        let store = self.store().await;
        drop(store);
        let db = turso::Builder::new_local(&self.path())
            .build()
            .await
            .unwrap();
        let conn = db.connect().unwrap();
        for sql in statements {
            conn.execute(sql, ()).await.unwrap();
        }
    }

    async fn rows(&self, sql: &str) -> Vec<Vec<turso::Value>> {
        let db = turso::Builder::new_local(&self.path())
            .build()
            .await
            .unwrap();
        let mut rows = db.connect().unwrap().query(sql, ()).await.unwrap();
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.unwrap() {
            let values = (0..row.column_count()).map(|i| row.get_value(i).unwrap());
            out.push(values.collect());
        }
        out
    }

    async fn version_rows(&self) -> Vec<Vec<turso::Value>> {
        self.rows("SELECT id, version FROM schema_version").await
    }
}

impl Drop for TursoFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn numbers(row: [i64; 2]) -> Vec<Vec<turso::Value>> {
    vec![row.map(turso::Value::Integer).to_vec()]
}

#[tokio::test]
async fn turso_writes_the_number_once() {
    for file in TursoFile::both("new") {
        for _ in 0..2 {
            file.store().await.migrate().await.unwrap();
            assert_eq!(file.version_rows().await, numbers([1, CURRENT]));
        }
    }
}

#[tokio::test]
async fn turso_databases_of_the_alphas_keep_every_row() {
    for number in NUMBERS {
        for file in TursoFile::both("alpha") {
            file.sql(&ALPHA_TURSO).await;
            file.sql(&ALPHA_ROWS).await;
            file.sql(number).await;
            for _ in 0..2 {
                let s = file.store().await;
                s.migrate().await.unwrap();
                alpha_rows_are_all_there(&s).await;
            }
            assert_eq!(file.version_rows().await, numbers([1, CURRENT]));
            old_tasks_get_a_time_when_they_change(&file.store().await).await;
            file.sql(&[FILL]).await;
            every_column_is_read(&file.store().await).await;
        }
    }
}

/// Unlike Postgres, Turso takes no lock for an upgrade.
#[tokio::test]
async fn turso_stores_that_upgrade_one_file_together_all_succeed() {
    for file in TursoFile::both("together") {
        file.sql(&ALPHA_TURSO).await;
        file.sql(&ALPHA_ROWS).await;
        let (a, b) = (file.store().await, file.store().await);
        let (a_done, b_done) = tokio::join!(a.migrate(), b.migrate());
        a_done.unwrap();
        b_done.unwrap();
        alpha_rows_are_all_there(&a).await;
        assert_eq!(file.version_rows().await, numbers([1, CURRENT]));
    }
}

#[tokio::test]
async fn turso_refuses_a_newer_number_and_changes_nothing() {
    for found in [CURRENT + 1, i64::MAX] {
        for file in TursoFile::both("newer") {
            let number = format!("INSERT INTO schema_version VALUES (1, {found})");
            file.sql(&[NEWER_TASKS, VERSION_TABLE, &number]).await;
            let tables = "SELECT name, sql FROM sqlite_schema ORDER BY name";
            let before = file.rows(tables).await;

            assert_too_new(file.store().await.migrate().await, found);

            assert_eq!(file.rows(tables).await, before);
            assert_eq!(file.version_rows().await, numbers([1, found]));
        }
    }
}

struct PgSchema {
    url: String,
    name: String,
}

impl PgSchema {
    async fn new(name: &str) -> Option<Self> {
        let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
            assert!(
                std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
                "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
            );
            eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
            return None;
        };
        let name = unique(name);
        let schema = Self { url, name };
        schema.store().await;
        Some(schema)
    }

    async fn store(&self) -> PgStore {
        PgStore::open_in_schema(&self.url, &self.name)
            .await
            .unwrap()
    }

    async fn raw(&self) -> PgConnection {
        let opts: PgConnectOptions = self.url.parse().unwrap();
        opts.options([("search_path", &self.name)])
            .connect()
            .await
            .unwrap()
    }

    async fn sql(&self, statements: &[&str]) {
        let mut conn = self.raw().await;
        for sql in statements {
            sqlx::query(AssertSqlSafe(*sql))
                .execute(&mut conn)
                .await
                .unwrap();
        }
    }

    async fn version_rows(&self) -> Vec<(i32, i64)> {
        sqlx::query_as("SELECT id, version FROM schema_version")
            .fetch_all(&mut self.raw().await)
            .await
            .unwrap()
    }

    async fn columns(&self) -> Vec<(String, String)> {
        let rows = sqlx::query(
            "SELECT table_name::text, column_name::text FROM information_schema.columns
             WHERE table_schema = $1 ORDER BY 1, ordinal_position",
        )
        .bind(&self.name)
        .fetch_all(&mut self.raw().await)
        .await
        .unwrap();
        rows.iter().map(|r| (r.get(0), r.get(1))).collect()
    }
}

#[tokio::test]
async fn postgres_writes_the_number_once() {
    let Some(schema) = PgSchema::new("new").await else {
        return;
    };
    for _ in 0..2 {
        schema.store().await.migrate().await.unwrap();
        assert_eq!(schema.version_rows().await, [(1, CURRENT)]);
    }
}

#[tokio::test]
async fn postgres_databases_of_the_alphas_keep_every_row() {
    for number in NUMBERS {
        let Some(schema) = PgSchema::new("alpha").await else {
            return;
        };
        schema.sql(&ALPHA_PG).await;
        schema.sql(&ALPHA_ROWS).await;
        schema.sql(number).await;
        for _ in 0..2 {
            let s = schema.store().await;
            s.migrate().await.unwrap();
            alpha_rows_are_all_there(&s).await;
        }
        assert_eq!(schema.version_rows().await, [(1, CURRENT)]);
        old_tasks_get_a_time_when_they_change(&schema.store().await).await;
        schema.sql(&[FILL]).await;
        every_column_is_read(&schema.store().await).await;
    }
}

#[tokio::test]
async fn postgres_refuses_a_newer_number_and_changes_nothing() {
    for found in [CURRENT + 1, i64::MAX] {
        for hold in [false, true] {
            let Some(schema) = PgSchema::new("newer").await else {
                return;
            };
            let number = format!("INSERT INTO schema_version VALUES (1, {found})");
            schema.sql(&[NEWER_TASKS, VERSION_TABLE, &number]).await;
            let before = schema.columns().await;

            let s = schema.store().await;
            if hold {
                s.hold().await.unwrap();
            }
            assert_too_new(s.migrate().await, found);

            assert_eq!(schema.columns().await, before);
            assert_eq!(schema.version_rows().await, [(1, found)]);
        }
    }
}

/// Another program's table of the same name, in a schema that is searched later.
#[tokio::test]
async fn postgres_reads_only_the_number_of_its_own_schema() {
    let (Some(own), Some(other)) = (PgSchema::new("own").await, PgSchema::new("other").await)
    else {
        return;
    };
    other
        .sql(&[VERSION_TABLE, "INSERT INTO schema_version VALUES (1, 99)"])
        .await;
    let sep = if own.url.contains('?') { '&' } else { '?' };
    let url = format!(
        "{}{sep}options=-csearch_path%3D{},{}",
        own.url, own.name, other.name
    );
    let s = PgStore::open(&url).await.unwrap();
    s.migrate().await.unwrap();
    assert_eq!(own.version_rows().await, [(1, CURRENT)]);
    assert_eq!(other.version_rows().await, [(1, 99)]);
}
