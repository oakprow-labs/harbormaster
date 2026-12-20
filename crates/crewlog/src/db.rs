use crate::{Error, Note, PgStore, Store, Task, TursoStore};

/// A store opened from a URL; see [`connect`].
pub enum Db {
    Turso(TursoStore),
    Postgres(PgStore),
}

/// Opens the backend a URL names: `turso://path` or `sqlite://path` for Turso.
/// `postgres://...` opens Postgres. `turso://path?mvcc` (MVCC) is not built yet.
pub async fn connect(url: &str) -> Result<Db, Error> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| Error::Config(format!("missing scheme in {url:?}")))?;
    match scheme {
        "turso" | "sqlite" => {
            if rest.rsplit_once('?').is_some_and(|(_, q)| q == "mvcc") {
                return Err(Error::Unsupported("MVCC mode".into()));
            }
            Ok(Db::Turso(TursoStore::open(rest).await?))
        }
        "postgres" | "postgresql" => Ok(Db::Postgres(PgStore::open(url).await?)),
        other => Err(Error::Config(format!("unknown scheme {other:?}"))),
    }
}

impl Store for Db {
    async fn migrate(&self) -> Result<(), Error> {
        match self {
            Db::Turso(s) => s.migrate().await,
            Db::Postgres(s) => s.migrate().await,
        }
    }
    async fn insert_note(&self, note: &Note) -> Result<(), Error> {
        match self {
            Db::Turso(s) => s.insert_note(note).await,
            Db::Postgres(s) => s.insert_note(note).await,
        }
    }
    async fn get_note(&self, id: &str) -> Result<Option<Note>, Error> {
        match self {
            Db::Turso(s) => s.get_note(id).await,
            Db::Postgres(s) => s.get_note(id).await,
        }
    }
    async fn count_notes(&self) -> Result<i64, Error> {
        match self {
            Db::Turso(s) => s.count_notes().await,
            Db::Postgres(s) => s.count_notes().await,
        }
    }
    async fn search_notes(&self, keyword: &str) -> Result<Vec<Note>, Error> {
        match self {
            Db::Turso(s) => s.search_notes(keyword).await,
            Db::Postgres(s) => s.search_notes(keyword).await,
        }
    }
    async fn search_notes_pattern(&self, pattern: &str) -> Result<Vec<Note>, Error> {
        match self {
            Db::Turso(s) => s.search_notes_pattern(pattern).await,
            Db::Postgres(s) => s.search_notes_pattern(pattern).await,
        }
    }
    async fn insert_task(&self, id: &str, title: &str) -> Result<(), Error> {
        match self {
            Db::Turso(s) => s.insert_task(id, title).await,
            Db::Postgres(s) => s.insert_task(id, title).await,
        }
    }
    async fn get_task(&self, id: &str) -> Result<Option<Task>, Error> {
        match self {
            Db::Turso(s) => s.get_task(id).await,
            Db::Postgres(s) => s.get_task(id).await,
        }
    }
    async fn claim_task(
        &self,
        id: &str,
        owner: &str,
        expected_version: i64,
    ) -> Result<bool, Error> {
        match self {
            Db::Turso(s) => s.claim_task(id, owner, expected_version).await,
            Db::Postgres(s) => s.claim_task(id, owner, expected_version).await,
        }
    }
}
