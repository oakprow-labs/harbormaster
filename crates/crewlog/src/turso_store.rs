use std::time::Duration;

use turso::{Connection, Row, Value};

use crate::{Entry, Error, Store};

const MAX_ATTEMPTS: u32 = 8;
const FIRST_BACKOFF: Duration = Duration::from_millis(5);

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS entries (
    id INTEGER PRIMARY KEY,
    body TEXT NOT NULL,
    claimed_by TEXT
)";

/// Store backed by an embedded Turso database in plain WAL mode.
pub struct TursoStore {
    conn: Connection,
}

fn is_retryable(err: &turso::Error) -> bool {
    matches!(err, turso::Error::Busy(_) | turso::Error::BusySnapshot(_))
}

impl TursoStore {
    /// Opens (creating if needed) the database at `path`; `:memory:` works too.
    pub async fn open(path: &str) -> Result<Self, Error> {
        let db = turso::Builder::new_local(path)
            .build()
            .await
            .map_err(backend)?;
        let conn = db.connect().map_err(backend)?;
        conn.execute(SCHEMA, ()).await.map_err(backend)?;
        Ok(Self { conn })
    }

    async fn retrying<T, F, Fut>(&self, mut op: F) -> Result<T, Error>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Result<T, turso::Error>>,
    {
        let mut backoff = FIRST_BACKOFF;
        for attempt in 1..=MAX_ATTEMPTS {
            match op().await {
                Ok(v) => return Ok(v),
                Err(e) if is_retryable(&e) => {
                    if attempt == MAX_ATTEMPTS {
                        return Err(Error::Busy { attempts: attempt });
                    }
                    tokio::time::sleep(backoff).await;
                    backoff *= 2;
                }
                Err(e) => return Err(backend(e)),
            }
        }
        unreachable!("the loop returns on its last attempt")
    }

    async fn collect(&self, sql: &str, params: Vec<Value>) -> Result<Vec<Entry>, Error> {
        self.retrying(|| async {
            let mut rows = self.conn.query(sql, params.clone()).await?;
            let mut out = Vec::new();
            while let Some(row) = rows.next().await? {
                out.push(entry(&row)?);
            }
            Ok(out)
        })
        .await
    }
}

fn backend(e: turso::Error) -> Error {
    Error::Backend(e.to_string())
}

fn entry(row: &Row) -> Result<Entry, turso::Error> {
    Ok(Entry {
        id: *row
            .get_value(0)?
            .as_integer()
            .ok_or_else(|| mismatch("id"))?,
        body: row
            .get_value(1)?
            .as_text()
            .ok_or_else(|| mismatch("body"))?
            .clone(),
        claimed_by: row.get_value(2)?.as_text().cloned(),
    })
}

fn mismatch(column: &str) -> turso::Error {
    turso::Error::ConversionFailure(format!("unexpected type in column {column}"))
}

impl Store for TursoStore {
    async fn insert(&self, body: &str) -> Result<i64, Error> {
        self.retrying(|| async {
            self.conn
                .execute("INSERT INTO entries (body) VALUES (?1)", [body])
                .await?;
            Ok(self.conn.last_insert_rowid())
        })
        .await
    }

    async fn claim(&self, worker: &str) -> Result<Option<Entry>, Error> {
        let rows = self
            .collect(
                "UPDATE entries SET claimed_by = ?1 WHERE id = (
                    SELECT id FROM entries WHERE claimed_by IS NULL ORDER BY id LIMIT 1
                 ) RETURNING id, body, claimed_by",
                vec![Value::Text(worker.to_owned())],
            )
            .await?;
        Ok(rows.into_iter().next())
    }

    async fn search(&self, text: &str) -> Result<Vec<Entry>, Error> {
        self.collect(
            "SELECT id, body, claimed_by FROM entries WHERE instr(body, ?1) > 0 ORDER BY id",
            vec![Value::Text(text.to_owned())],
        )
        .await
    }
}
