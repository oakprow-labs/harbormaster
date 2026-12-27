//! The databases that the snapshot and restore tests run on: Turso, plain and MVCC, and
//! Postgres if `HARBORMASTER_TEST_PG_URL` is set, as in `pg_store.rs`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use crewlog::{Db, PgStore, Store, TursoStore};
use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{AssertSqlSafe, ConnectOptions, Row};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A database that each test has to itself.
pub enum Place {
    Turso { dir: PathBuf, mvcc: bool },
    Postgres { url: String, schema: String },
}

pub struct Column {
    pub table: String,
    pub name: String,
    pub is_text: bool,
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
    pub fn all(test: &str) -> Vec<Self> {
        let unique = || {
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            format!("board_{test}_{}_{n}", std::process::id())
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

    pub fn name(&self) -> &str {
        match self {
            Self::Turso { mvcc: false, .. } => "turso",
            Self::Turso { mvcc: true, .. } => "turso mvcc",
            Self::Postgres { .. } => "postgres",
        }
    }

    pub async fn store(&self) -> Db {
        let store = self.unmigrated().await;
        store.migrate().await.unwrap();
        store
    }

    /// The store before its tables are made.
    pub async fn unmigrated(&self) -> Db {
        match self {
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
        }
    }

    pub async fn sql(&self, statements: &[String]) {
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

    /// The first column, text, of every row that `sql` gives.
    pub async fn texts(&self, sql: &str) -> Vec<String> {
        match self {
            Self::Turso { dir, .. } => {
                let rows = turso_texts(&turso_connection(dir).await, sql, &[0]).await;
                rows.into_iter().flatten().collect()
            }
            Self::Postgres { url, schema } => sqlx::query_scalar(AssertSqlSafe(sql.to_owned()))
                .fetch_all(&mut pg_connection(url, schema).await)
                .await
                .unwrap(),
        }
    }

    /// Every column of every table the database really has, in the order of the tables'
    /// names. The database's own tables are left out.
    pub async fn columns(&self) -> Vec<Column> {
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

pub async fn turso_connection(dir: &std::path::Path) -> turso::Connection {
    let path = dir.join("crew.db").display().to_string();
    let db = turso::Builder::new_local(&path).build().await.unwrap();
    db.connect().unwrap()
}

pub async fn turso_texts(
    conn: &turso::Connection,
    sql: &str,
    wanted: &[usize],
) -> Vec<Vec<String>> {
    let mut rows = conn.query(sql, ()).await.unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        let text = |i: &usize| row.get_value(*i).unwrap().as_text().unwrap().clone();
        out.push(wanted.iter().map(text).collect());
    }
    out
}

pub async fn pg_connection(url: &str, schema: &str) -> PgConnection {
    let opts: PgConnectOptions = url.parse().unwrap();
    opts.options([("search_path", schema)])
        .connect()
        .await
        .unwrap()
}
