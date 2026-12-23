//! `Store::snapshot`: every row and every column, all as they were at one moment. Each
//! test runs on Turso, plain and MVCC, and on Postgres if `HARBORMASTER_TEST_PG_URL` is
//! set, as in `pg_store.rs`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crewlog::{Db, Note, PgStore, Snapshot, Store, TursoStore};
use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{AssertSqlSafe, ConnectOptions, Row};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A database that each test has to itself.
enum Place {
    Turso { dir: PathBuf, mvcc: bool },
    Postgres { url: String, schema: String },
}

struct Column {
    table: String,
    name: String,
    is_text: bool,
}

impl Column {
    fn new(table: String, name: String, kind: &str) -> Self {
        let is_text = kind.eq_ignore_ascii_case("text");
        Self {
            table,
            name,
            is_text,
        }
    }
}

impl Place {
    fn all(test: &str) -> Vec<Self> {
        let unique = || {
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            format!("snap_{test}_{}_{n}", std::process::id())
        };
        let mut places: Vec<_> = [false, true]
            .into_iter()
            .map(|mvcc| {
                let dir = std::env::temp_dir().join(unique());
                std::fs::create_dir_all(&dir).unwrap();
                Self::Turso { dir, mvcc }
            })
            .collect();
        if let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") {
            let schema = unique();
            places.push(Self::Postgres { url, schema });
        } else {
            assert!(
                std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
                "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
            );
            eprintln!("skipping Postgres: HARBORMASTER_TEST_PG_URL is not set");
        }
        places
    }

    fn name(&self) -> &str {
        match self {
            Self::Turso { mvcc: false, .. } => "turso",
            Self::Turso { mvcc: true, .. } => "turso mvcc",
            Self::Postgres { .. } => "postgres",
        }
    }

    async fn store(&self) -> Db {
        let store = match self {
            Self::Turso { dir, mvcc } => {
                let path = dir.join("crew.db").display().to_string();
                Db::Turso(if *mvcc {
                    TursoStore::open_mvcc(&path).await.unwrap()
                } else {
                    TursoStore::open(&path).await.unwrap()
                })
            }
            Self::Postgres { url, schema } => {
                Db::Postgres(PgStore::open_in_schema(url, schema).await.unwrap())
            }
        };
        store.migrate().await.unwrap();
        store
    }

    async fn sql(&self, statements: &[String]) {
        match self {
            Self::Turso { dir, .. } => {
                let conn = turso_connection(dir).await;
                for sql in statements {
                    conn.execute(sql, ()).await.unwrap();
                }
            }
            Self::Postgres { url, schema } => {
                let mut conn = pg_connection(url, schema).await;
                for sql in statements {
                    sqlx::query(AssertSqlSafe(sql.clone()))
                        .execute(&mut conn)
                        .await
                        .unwrap();
                }
            }
        }
    }

    /// Every column of every table the database really has, in the order of the tables'
    /// names. The database's own tables are left out.
    async fn columns(&self) -> Vec<Column> {
        match self {
            Self::Turso { dir, .. } => {
                let conn = turso_connection(dir).await;
                let tables = "SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name";
                let mut columns = Vec::new();
                for table in turso_texts(&conn, tables, &[0]).await {
                    let table = &table[0];
                    if table.starts_with("sqlite_") || table.starts_with("__turso_internal_") {
                        continue;
                    }
                    let info = format!("PRAGMA table_info({table})");
                    for column in turso_texts(&conn, &info, &[1, 2]).await {
                        columns.push(Column::new(table.clone(), column[0].clone(), &column[1]));
                    }
                }
                columns
            }
            Self::Postgres { url, schema } => sqlx::query(
                "SELECT table_name::text, column_name::text, data_type::text
                 FROM information_schema.columns WHERE table_schema = $1
                 ORDER BY table_name::text COLLATE \"C\", ordinal_position",
            )
            .bind(schema)
            .fetch_all(&mut pg_connection(url, schema).await)
            .await
            .unwrap()
            .iter()
            .map(|r| Column::new(r.get(0), r.get(1), &r.get::<String, _>(2)))
            .collect(),
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        if let Self::Turso { dir, .. } = self {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

async fn turso_connection(dir: &std::path::Path) -> turso::Connection {
    let path = dir.join("crew.db").display().to_string();
    let db = turso::Builder::new_local(&path).build().await.unwrap();
    db.connect().unwrap()
}

async fn turso_texts(conn: &turso::Connection, sql: &str, wanted: &[usize]) -> Vec<Vec<String>> {
    let mut rows = conn.query(sql, ()).await.unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        let text = |i: &usize| row.get_value(*i).unwrap().as_text().unwrap().clone();
        out.push(wanted.iter().map(text).collect());
    }
    out
}

async fn pg_connection(url: &str, schema: &str) -> PgConnection {
    let opts: PgConnectOptions = url.parse().unwrap();
    opts.options([("search_path", schema)])
        .connect()
        .await
        .unwrap()
}

#[tokio::test]
async fn an_empty_board_gives_an_empty_snapshot() {
    for place in Place::all("empty") {
        let snapshot = place.store().await.snapshot().await.unwrap();
        assert_eq!(snapshot, Snapshot::default(), "{}", place.name());
    }
}

/// The server holds its database, so the store does too.
#[tokio::test]
async fn a_snapshot_has_every_row_in_the_same_order_on_every_database() {
    for place in Place::all("rows") {
        let s = place.store().await;
        s.hold().await.unwrap();
        // A locale's order would put `a` before `B`.
        for id in ["a", "é", "B"] {
            s.insert_task(id, "work", 10).await.unwrap();
        }
        assert!(s.claim_task_leased("a", "ann", 0, 20, 30).await.unwrap());
        let under_claim = Note::new("n-a", 5, "ann", "observation", "line 1\nline 2");
        assert!(
            s.insert_note_fenced(&under_claim, "a", "ann", 1, 21)
                .await
                .unwrap()
        );
        for (id, ts) in [("n-é", 5), ("n-B", 5), ("n-z", -1)] {
            let note = Note::new(id, ts, "bob", "decision", "");
            s.insert_note(&note, 22).await.unwrap();
        }

        let snapshot = s.snapshot().await.unwrap();

        let mut tasks = Vec::new();
        for id in ["B", "a", "é"] {
            tasks.extend(s.get_task(id).await.unwrap());
        }
        let mut notes = Vec::new();
        for id in ["n-z", "n-B", "n-a", "n-é"] {
            notes.extend(s.get_note(id).await.unwrap());
        }
        assert_eq!((tasks.len(), notes.len()), (3, 4), "{}", place.name());
        assert_eq!(snapshot.tasks, tasks, "{}", place.name());
        assert_eq!(snapshot.notes, notes, "{}", place.name());
    }
}

/// Puts a value of its own in every column the database really has, and returns the
/// columns whose value is not in a snapshot under the column's name.
async fn left_out(place: &Place) -> Vec<String> {
    drop(place.store().await);
    let columns: Vec<_> = place
        .columns()
        .await
        .into_iter()
        .filter(|c| c.table != "schema_version")
        .collect();
    let value = |i: usize, c: &Column, quote: char| {
        if c.is_text {
            format!("{quote}{}.{}{quote}", c.table, c.name)
        } else {
            (1000 + i).to_string()
        }
    };
    let tables: HashSet<_> = columns.iter().map(|c| c.table.as_str()).collect();
    let mut inserts = Vec::new();
    for table in tables {
        let own = || {
            let all = columns.iter().enumerate();
            all.filter(move |(_, c)| c.table == table)
        };
        let names: Vec<_> = own().map(|(_, c)| c.name.as_str()).collect();
        let values: Vec<_> = own().map(|(i, c)| value(i, c, '\'')).collect();
        inserts.push(format!(
            "INSERT INTO {table} ({}) VALUES ({})",
            names.join(", "),
            values.join(", ")
        ));
    }
    place.sql(&inserts).await;

    let shown = format!("{:?}", place.store().await.snapshot().await.unwrap());
    let is_shown = |i: usize, c: &Column| {
        let value = value(i, c, '"');
        shown.contains(&format!("{}: {value}", c.name))
            || shown.contains(&format!("{}: Some({value})", c.name))
    };
    columns
        .iter()
        .enumerate()
        .filter(|(i, c)| !is_shown(*i, c))
        .map(|(_, c)| format!("{}.{}", c.table, c.name))
        .collect()
}

/// `schema_version` is the one table a snapshot leaves out: it describes the database,
/// not the board.
#[tokio::test]
async fn a_snapshot_leaves_out_no_column_of_any_table() {
    for place in Place::all("columns") {
        assert_eq!(left_out(&place).await, [""; 0], "{}", place.name());

        // The check itself must notice a column or a table that nobody reads.
        let forget = [
            "DELETE FROM tasks",
            "DELETE FROM notes",
            "ALTER TABLE tasks ADD COLUMN forgotten TEXT",
            "ALTER TABLE notes ADD COLUMN lost BIGINT",
            "CREATE TABLE extra (id TEXT PRIMARY KEY)",
        ];
        place.sql(&forget.map(str::to_owned)).await;
        assert_eq!(
            left_out(&place).await,
            ["extra.id", "notes.lost", "tasks.forgotten"],
            "{}",
            place.name()
        );
    }
}

/// Finishes task after task, and adds the note of each once the task is finished.
async fn finish_then_note(s: Arc<Db>) {
    for i in 0.. {
        let id = format!("t{i}");
        s.insert_task(&id, "x", 0).await.unwrap();
        assert!(s.claim_task_leased(&id, "ann", 0, 0, 30).await.unwrap());
        assert!(s.finish_task(&id, "ann", 1, 1, "done").await.unwrap());
        let note = Note::new(&id, i, "ann", "handoff", "finished");
        s.insert_note(&note, 1).await.unwrap();
    }
}

/// At any one moment every note's task is finished, and at most the newest finished task
/// has no note yet. Tables read at two moments break one or the other, whichever is read
/// first. The long titles make reading take longer than several writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_snapshot_taken_during_writes_shows_one_moment() {
    const DIFFERENT: usize = 50;
    for place in Place::all("moment") {
        let s = Arc::new(place.store().await);
        let long = "x".repeat(10_000);
        for i in 0..300 {
            s.insert_task(&format!("open{i}"), &long, 0).await.unwrap();
        }
        let writer = tokio::spawn(finish_then_note(Arc::clone(&s)));
        let taking = async {
            let mut seen = HashSet::new();
            while seen.len() < DIFFERENT {
                assert!(!writer.is_finished(), "{}: the writer failed", place.name());
                let snapshot = s.snapshot().await.unwrap();
                let finished: HashSet<_> = snapshot
                    .tasks
                    .iter()
                    .filter(|t| t.state == "done")
                    .map(|t| t.id.as_str())
                    .collect();
                for note in &snapshot.notes {
                    assert!(
                        finished.contains(note.id.as_str()),
                        "{}: note {} is there and its task is not finished",
                        place.name(),
                        note.id
                    );
                }
                let without_note = finished.len() - snapshot.notes.len();
                assert!(
                    without_note <= 1,
                    "{}: {without_note} finished tasks have no note",
                    place.name()
                );
                seen.insert(snapshot.notes.len());
            }
        };
        tokio::time::timeout(Duration::from_secs(120), taking)
            .await
            .expect("the writer must keep adding notes");
        writer.abort();
        let _ = writer.await;
    }
}

/// The transaction is over once the rows are in memory, so whoever sends them slowly
/// does not hold up a checkpoint.
#[tokio::test]
async fn a_snapshot_in_memory_blocks_no_checkpoint() {
    for place in Place::all("checkpoint") {
        let s = place.store().await;
        s.insert_task("t", "x", 0).await.unwrap();
        let snapshot = s.snapshot().await.unwrap();
        s.insert_task("u", "x", 0).await.unwrap();
        if let Db::Turso(turso) = &s {
            turso.checkpoint().await.unwrap();
        }
        assert_eq!(snapshot.tasks.len(), 1, "{}", place.name());
    }
}
