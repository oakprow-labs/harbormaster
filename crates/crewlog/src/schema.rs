//! The number a database carries in `schema_version`, and which steps it still needs.

use crate::Error;

/// The number `migrate` gives a database: which changes to the tables it has (ADR 0059).
pub const SCHEMA_NUMBER: i64 = 7;

/// Statements that take a database from one number to the next. On Turso an upgrade
/// that was cut off runs them again, so each must be safe to repeat. There, a column
/// that is already in the table is not added again, so `ALTER TABLE .. ADD COLUMN ..`
/// is safe if it adds one column.
pub(crate) type Step = &'static [&'static str];

/// The steps a database at `found` still needs; its number becomes `steps.len()`.
/// A number this build does not know is an error.
pub(crate) fn missing(steps: &[Step], found: i64) -> Result<&[Step], Error> {
    let done = usize::try_from(found.max(0)).unwrap_or(usize::MAX);
    steps.get(done..).ok_or_else(|| {
        Error::Unsupported(format!(
            "this database has schema {found}; this harbormaster knows up to {}; use a newer one",
            steps.len()
        ))
    })
}

/// Refuses a database that has other tables than `steps` make, newer or older.
pub(crate) fn check_current(steps: &[Step], found: i64) -> Result<(), Error> {
    if missing(steps, found)?.is_empty() {
        return Ok(());
    }
    Err(Error::Unsupported(format!(
        "this database has schema {found} and has not been upgraded to {}",
        steps.len()
    )))
}

/// Writes the number after `steps`, and never lowers the one that is there.
pub(crate) fn write_number(steps: &[Step]) -> String {
    format!(
        "INSERT INTO schema_version (id, version) VALUES (1, {})
         ON CONFLICT (id) DO UPDATE SET version = excluded.version
         WHERE schema_version.version < excluded.version",
        steps.len()
    )
}

/// Upgrades with more steps than this build has, so that an older and a newer build
/// can meet on one database. The public behaviour is in `tests/schema_version.rs`.
#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::Duration;

    use sqlx::postgres::PgConnection;
    use sqlx::{AssertSqlSafe, Connection};

    use super::{Step, missing};
    use crate::turso_store::STEPS;
    use crate::{Error, NewTask, Note, PgStore, Store, Task, TursoStore, pg_store};

    const TABLE: &str = "CREATE TABLE IF NOT EXISTS schema_version (
        id INTEGER PRIMARY KEY, version BIGINT NOT NULL)";
    /// All that the store itself needs, in one step.
    const BASE: Step = &[
        TABLE,
        "ALTER TABLE tasks ADD COLUMN repo TEXT",
        "ALTER TABLE tasks ADD COLUMN assignee TEXT",
        "ALTER TABLE tasks ADD COLUMN created_by TEXT",
        "ALTER TABLE tasks ADD COLUMN created_at BIGINT",
        "ALTER TABLE tasks ADD COLUMN updated_at BIGINT",
        "ALTER TABLE tasks ADD COLUMN brief TEXT",
        "ALTER TABLE notes ADD COLUMN task TEXT",
        "ALTER TABLE notes ADD COLUMN received_at BIGINT",
        "CREATE TABLE IF NOT EXISTS repo_limits (repo TEXT PRIMARY KEY, max_claims BIGINT)",
        "CREATE TABLE IF NOT EXISTS task_blockers (task TEXT, blocker TEXT)",
    ];
    const OLDER: [Step; 1] = [BASE];
    const NEWER: [Step; 2] = [
        BASE,
        &[
            "CREATE TABLE IF NOT EXISTS extra (id TEXT PRIMARY KEY)",
            "CREATE TABLE IF NOT EXISTS more (id TEXT PRIMARY KEY)",
        ],
    ];

    static NEXT: AtomicU32 = AtomicU32::new(0);

    fn unique(name: &str) -> String {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        format!("steps_{name}_{}_{n}", std::process::id())
    }

    fn assert_refused(result: Result<(), Error>) {
        assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
    }

    #[test]
    fn only_a_number_above_the_last_step_is_refused() {
        for (found, left) in [(i64::MIN, 2), (-1, 2), (0, 2), (1, 1), (2, 0)] {
            assert_eq!(missing(&NEWER, found).unwrap().len(), left, "{found}");
        }
        for found in [3, i64::MAX] {
            assert_refused(missing(&NEWER, found).map(drop));
        }
    }

    struct TursoFile(PathBuf, bool);

    impl TursoFile {
        fn new(name: &str, mvcc: bool) -> Self {
            let dir = std::env::temp_dir().join(unique(name));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir, mvcc)
        }

        async fn store(&self) -> TursoStore {
            let path = self.0.join("crew.db").display().to_string();
            if self.1 {
                TursoStore::open_mvcc(&path).await.unwrap()
            } else {
                TursoStore::open(&path).await.unwrap()
            }
        }

        async fn sql(&self, sql: &str) {
            let path = self.0.join("crew.db").display().to_string();
            drop(self.store().await);
            let db = turso::Builder::new_local(&path).build().await.unwrap();
            db.connect().unwrap().execute(sql, ()).await.unwrap();
        }

        async fn number(&self) -> i64 {
            self.store().await.schema_number().await.unwrap()
        }
    }

    impl Drop for TursoFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const BEFORE_LEASES: [&str; 2] = [
        "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL, state TEXT NOT NULL,
         owner TEXT, version INTEGER NOT NULL)",
        "INSERT INTO tasks VALUES ('old', 'kept', 'claimed', 'ann', 1)",
    ];

    /// Stops an upgrade after `done` statements and starts again; false once `done` is
    /// the whole upgrade.
    async fn cut_and_restart(file: &TursoFile, done: usize) -> bool {
        let s = file.store().await;
        let plan = s.upgrade_plan(&NEWER).await.unwrap();
        for sql in &plan[..done] {
            s.run(sql, vec![]).await.unwrap();
        }
        drop(s);
        let cut = done < plan.len();
        assert_eq!(file.number().await, if cut { 0 } else { 2 }, "after {done}");

        let s = file.store().await;
        s.upgrade(&NEWER).await.unwrap();
        assert_eq!(s.schema_number().await.unwrap(), 2, "after {done}");
        for table in ["notes", "extra", "more"] {
            let sql = format!("SELECT 1 FROM {table}");
            assert!(s.rows(&sql, vec![], |_| Ok(())).await.unwrap().is_empty());
        }
        s.insert_task("new", "x", 0).await.unwrap();
        assert!(s.claim_task_leased("new", "bob", 0, 100, 30).await.unwrap());
        cut
    }

    #[tokio::test]
    async fn a_turso_upgrade_cut_off_after_any_statement_is_completed() {
        for mvcc in [false, true] {
            for old_rows in [false, true] {
                let mut done = 0;
                loop {
                    let file = TursoFile::new("cut", mvcc);
                    if old_rows {
                        for sql in BEFORE_LEASES {
                            file.sql(sql).await;
                        }
                    }
                    let cut = cut_and_restart(&file, done).await;
                    if old_rows {
                        let t = file.store().await.get_task("old").await.unwrap().unwrap();
                        assert_eq!((t.title.as_str(), t.state.as_str()), ("kept", "claimed"));
                        assert_eq!((t.owner.as_deref(), t.version), (Some("ann"), 1));
                        assert_eq!((t.created_at, t.updated_at), (None, None));
                    }
                    if !cut {
                        break;
                    }
                    done += 1;
                }
                assert_eq!(done, if old_rows { 17 } else { 16 });
            }
        }
    }

    /// What `0.1.0-alpha.1` and `0.2.0-alpha.1` leave on Turso.
    const ALPHA: [&str; 4] = [
        "CREATE TABLE notes (id TEXT PRIMARY KEY, ts INTEGER NOT NULL, author TEXT NOT NULL,
         kind TEXT NOT NULL, body TEXT NOT NULL)",
        "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL, state TEXT NOT NULL,
         owner TEXT, version INTEGER NOT NULL, lease_until INTEGER)",
        "INSERT INTO notes VALUES ('n', 7, 'ann', 'decision', 'keep me')",
        "INSERT INTO tasks VALUES ('old', 'kept', 'claimed', 'ann', 1, 500)",
    ];
    const NUMBER_ONE: [&str; 2] = [TABLE, "INSERT INTO schema_version VALUES (1, 1)"];

    async fn old_columns(s: &TursoStore) -> Vec<turso::Value> {
        let sql = "SELECT id, ts, author, kind, body FROM notes
            UNION ALL SELECT id, title, state, owner, version FROM tasks";
        s.rows(sql, vec![], |r| {
            (0..5)
                .map(|i| r.get_value(i))
                .collect::<Result<Vec<_>, _>>()
        })
        .await
        .unwrap()
        .concat()
    }

    /// The real steps from number 2 on, not the copy in `BASE`.
    #[tokio::test]
    async fn a_turso_upgrade_of_an_alpha_that_is_cut_off_keeps_every_row_and_number() {
        for mvcc in [false, true] {
            for (number, sql) in [(0, &[][..]), (1, &NUMBER_ONE[..])] {
                let mut done = 0;
                loop {
                    let file = TursoFile::new("times", mvcc);
                    for sql in ALPHA.iter().chain(sql) {
                        file.sql(sql).await;
                    }
                    let s = file.store().await;
                    let before = old_columns(&s).await;
                    let plan = s.upgrade_plan(&STEPS).await.unwrap();
                    if done == plan.len() {
                        break;
                    }
                    for sql in &plan[..done] {
                        s.run(sql, vec![]).await.unwrap();
                    }
                    drop(s);
                    assert_eq!(file.number().await, number, "after {done}");
                    let s = file.store().await;
                    assert_eq!(old_columns(&s).await, before, "after {done}");

                    s.migrate().await.unwrap();
                    assert_eq!(s.schema_number().await.unwrap(), 7, "after {done}");
                    assert_eq!(old_columns(&s).await, before, "after {done}");
                    let t = s.get_task("old").await.unwrap().unwrap();
                    assert_eq!((t.created_at, t.updated_at), (None, None));
                    let n = s.get_note("n").await.unwrap().unwrap();
                    assert_eq!((n.task, n.received_at), (None, None));
                    done += 1;
                }
                assert!(done > STEPS[1..].concat().len(), "{done}");
            }
        }
    }

    /// A database at `number` is refused by each build that knows only `older` steps.
    async fn refused_by_the_builds_that_know(name: &str, number: usize, older: &[usize]) {
        let refused = |known: usize, result: Result<(), Error>| match result {
            Err(Error::Unsupported(said)) => assert_eq!(
                said,
                format!(
                    "this database has schema {number}; this harbormaster knows up to {known}; \
                     use a newer one"
                )
            ),
            other => panic!("{other:?}"),
        };
        for mvcc in [false, true] {
            let file = TursoFile::new(name, mvcc);
            let s = file.store().await;
            s.upgrade(&STEPS[..number]).await.unwrap();
            for &known in older {
                refused(known, s.upgrade(&STEPS[..known]).await);
            }
        }
        let Some(pg) = Pg::new(name).await else {
            return;
        };
        let s = pg.store().await;
        s.upgrade(&pg_store::STEPS[..number]).await.unwrap();
        for &known in older {
            refused(known, s.upgrade(&pg_store::STEPS[..known]).await);
        }
        pg.drop_schema().await;
    }

    /// `0.2.0-alpha.2` knows the first two steps.
    #[tokio::test]
    async fn a_database_with_limits_is_refused_by_the_build_before_them() {
        refused_by_the_builds_that_know("limits", 3, &[2]).await;
    }

    /// `0.2.0-alpha.2` knows the first two steps, a build with the limits the first three, one
    /// with the links the first four and one that cancels but cannot reopen the first five.
    #[tokio::test]
    async fn a_database_with_links_is_refused_by_the_builds_before_them() {
        refused_by_the_builds_that_know("links", 4, &[2, 3]).await;
        refused_by_the_builds_that_know("cancel", 5, &[2, 3, 4]).await;
        refused_by_the_builds_that_know("reopen", 6, &[2, 3, 4, 5]).await;
    }

    /// Every build before failure memory refuses a database that has it.
    #[tokio::test]
    async fn a_database_with_failure_memory_is_refused_by_the_builds_before_it() {
        refused_by_the_builds_that_know("failures", 7, &[2, 3, 4, 5, 6]).await;
    }

    /// Tells a program that is to be killed which file to upgrade and how far.
    const KILLED_FILE: &str = "CREWLOG_KILLED_FILE";

    /// Not a test of its own but the program that is killed. It runs the first statements
    /// of an upgrade, says so and waits.
    #[tokio::test]
    async fn the_turso_upgrade_that_is_killed() {
        let Ok(told) = std::env::var(KILLED_FILE) else {
            return;
        };
        let [done, mvcc, to, dir] = told.splitn(4, ' ').collect::<Vec<_>>()[..] else {
            panic!("{told}");
        };
        let file = TursoFile(dir.into(), mvcc == "true");
        let s = file.store().await;
        let steps = &STEPS[..to.parse().unwrap()];
        let plan = s.upgrade_plan(steps).await.unwrap();
        for sql in &plan[..done.parse().unwrap()] {
            s.run(sql, vec![]).await.unwrap();
        }
        println!("\nran {done}");
        std::future::pending::<()>().await;
    }

    const CLAIMED: &str = "INSERT INTO tasks (id, title, state, owner, version, lease_until, repo)
        VALUES ('t', 'x', 'claimed', 'ann', 1, 500, 'web')";

    /// Starts the test `name` as a program with `told` in `variable`.
    fn start(name: &str, variable: &str, told: &str) -> Child {
        Command::new(std::env::current_exe().unwrap())
            .args([&format!("schema::tests::{name}"), "--exact", "--nocapture"])
            .env(variable, told)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn kill(mut program: Child) {
        program.kill().unwrap();
        program.wait().unwrap();
    }

    const LIMIT_ROWS: &str = "SELECT repo, max_claims FROM repo_limits";
    const LINK_ROWS: &str = "SELECT task, blocker FROM task_blockers";
    const END_ROWS: &str = "SELECT task FROM task_ends";
    const FAILURE_ROWS: &str = "SELECT id FROM failures";
    const FAILURE_EVENT_ROWS: &str = "SELECT failure FROM failure_events";
    const LESSON_ROWS: &str = "SELECT id FROM lessons";

    /// Kills an upgrade from `from` to `to` after each of its `statements` and completes
    /// it. The rows that were there stay, and the new tables are empty.
    async fn killed_after_each_statement(
        mvcc: bool,
        from: usize,
        to: usize,
        statements: usize,
        new_tables: &[&str],
    ) {
        let number = |steps: usize| i64::try_from(steps).unwrap();
        for done in 0.. {
            let file = TursoFile::new("killed", mvcc);
            let s = file.store().await;
            s.upgrade(&STEPS[..from]).await.unwrap();
            s.run(CLAIMED, vec![]).await.unwrap();
            s.insert_note(&Note::new("n", 1, "ann", "k", "x"), 6)
                .await
                .unwrap();
            let before = old_columns(&s).await;
            let planned = s.upgrade_plan(&STEPS[..to]).await.unwrap().len();
            drop(s);
            if done > planned {
                assert_eq!(planned, statements);
                break;
            }

            let told = format!("{done} {mvcc} {to} {}", file.0.display());
            let mut program = start("the_turso_upgrade_that_is_killed", KILLED_FILE, &told);
            let lines = BufReader::new(program.stdout.take().unwrap()).lines();
            let ran = lines.map_while(Result::ok).find(|l| l.starts_with("ran "));
            assert_eq!(ran, Some(format!("ran {done}")));
            kill(program);

            let s = file.store().await;
            let left = if done == planned { to } else { from };
            let found = s.schema_number().await.unwrap();
            assert_eq!(found, number(left), "after {done}");
            assert_eq!(old_columns(&s).await, before, "after {done}");
            s.upgrade(&STEPS[..to]).await.unwrap();
            let found = s.schema_number().await.unwrap();
            assert_eq!(found, number(to), "after {done}");
            assert_eq!(old_columns(&s).await, before, "after {done}");
            for sql in new_tables {
                let rows = s.rows(sql, vec![], |_| Ok(())).await.unwrap();
                assert!(rows.is_empty(), "{sql} after {done}");
            }
        }
    }

    /// From the number and the rows that `0.2.0-alpha.2` leaves to number 3.
    #[tokio::test]
    async fn a_turso_upgrade_to_the_limits_survives_kill_9_after_each_statement() {
        for mvcc in [false, true] {
            killed_after_each_statement(mvcc, 2, 3, 4, &[LIMIT_ROWS]).await;
        }
    }

    /// From the number and the rows that `0.2.0-alpha.2` leaves, and from numbers 3 and 4,
    /// to the links and on to number 5, and from numbers 2 to 5 to number 6.
    #[tokio::test]
    async fn a_turso_upgrade_to_the_links_survives_kill_9_after_each_statement() {
        for mvcc in [false, true] {
            for (from, to, statements) in [(2, 4, 5), (3, 4, 4), (2, 5, 5), (3, 5, 4), (4, 5, 3)] {
                let new_tables = [LIMIT_ROWS, LINK_ROWS];
                killed_after_each_statement(mvcc, from, to, statements, &new_tables).await;
            }
            for (from, statements) in [(2, 6), (3, 5), (4, 4), (5, 4)] {
                let new_tables = [LIMIT_ROWS, LINK_ROWS, END_ROWS];
                killed_after_each_statement(mvcc, from, 6, statements, &new_tables).await;
            }
        }
    }

    #[tokio::test]
    async fn a_turso_upgrade_to_failure_memory_survives_kill_9_after_each_statement() {
        for mvcc in [false, true] {
            for (from, statements) in [(2, 9), (3, 8), (4, 7), (5, 7), (6, 6)] {
                let new_tables = [
                    LIMIT_ROWS,
                    LINK_ROWS,
                    END_ROWS,
                    FAILURE_ROWS,
                    FAILURE_EVENT_ROWS,
                    LESSON_ROWS,
                ];
                killed_after_each_statement(mvcc, from, 7, statements, &new_tables).await;
            }
        }
    }

    #[tokio::test]
    async fn a_turso_upgrade_with_a_statement_that_fails_keeps_its_number() {
        const FAILING: [Step; 2] = [
            &["ALTER TABLE nowhere ADD COLUMN x TEXT"],
            &["CREATE TABLE notes (id TEXT)"],
        ];
        for mvcc in [false, true] {
            for step in FAILING {
                let file = TursoFile::new("failing", mvcc);
                let s = file.store().await;
                s.upgrade(&OLDER).await.unwrap();
                let result = s.upgrade(&[BASE, step]).await;
                assert!(
                    matches!(result, Err(Error::Backend(_))),
                    "{step:?}: {result:?}"
                );
                assert_eq!(s.schema_number().await.unwrap(), 1, "{step:?}");
            }
        }
    }

    /// The statement fails and the table is there, as after a lost race. Here it fails
    /// because the connection may not write.
    #[tokio::test]
    async fn a_turso_upgrade_goes_on_if_a_table_it_failed_to_create_is_there() {
        for mvcc in [false, true] {
            let file = TursoFile::new("there", mvcc);
            let s = file.store().await;
            s.upgrade(&NEWER).await.unwrap();
            s.run("PRAGMA query_only = 1", vec![]).await.unwrap();
            for sql in [
                "CREATE TABLE IF NOT EXISTS notes (id TEXT)",
                TABLE,
                "CREATE TABLE IF NOT EXISTS extra(id TEXT)",
            ] {
                assert!(s.run(sql, vec![]).await.is_err(), "{sql}");
                s.apply(&NEWER, &[sql.to_owned()]).await.unwrap();
            }
            let missing = "CREATE TABLE IF NOT EXISTS absent (id TEXT)".to_owned();
            let result = s.apply(&NEWER, &[missing]).await;
            assert!(matches!(result, Err(Error::Backend(_))), "{result:?}");
        }
    }

    /// An index has the name, so there is no table of that name after the failure.
    #[tokio::test]
    async fn a_turso_upgrade_stops_if_a_table_it_failed_to_create_is_missing() {
        for mvcc in [false, true] {
            let file = TursoFile::new("missing", mvcc);
            let s = file.store().await;
            s.upgrade(&OLDER).await.unwrap();
            s.run("CREATE INDEX extra ON notes (id)", vec![])
                .await
                .unwrap();
            let result = s.upgrade(&NEWER).await;
            assert!(matches!(result, Err(Error::Backend(_))), "{result:?}");
            assert_eq!(s.schema_number().await.unwrap(), 1);
        }
    }

    #[tokio::test]
    async fn a_turso_upgrade_of_a_busy_file_stays_busy_at_a_table_that_is_there() {
        for mvcc in [false, true] {
            let file = TursoFile::new("held", mvcc);
            let s = file.store().await;
            s.upgrade(&OLDER).await.unwrap();
            let path = file.0.join("crew.db").display().to_string();
            let db = turso::Builder::new_local(&path).build().await.unwrap();
            let holder = db.connect().unwrap();
            holder.execute("BEGIN IMMEDIATE", ()).await.unwrap();
            let result = s.apply(&OLDER, &[TABLE.to_owned()]).await;
            assert!(matches!(result, Err(Error::Busy { .. })), "{result:?}");
            holder.execute("ROLLBACK", ()).await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_turso_upgrade_overtaken_by_a_newer_build_refuses_and_keeps_its_number() {
        for mvcc in [false, true] {
            let file = TursoFile::new("overtaken", mvcc);
            let (older, newer) = (file.store().await, file.store().await);
            let plan = older.upgrade_plan(&OLDER).await.unwrap();
            newer.upgrade(&NEWER).await.unwrap();
            assert_refused(older.apply(&OLDER, &plan).await);
            assert_eq!(newer.schema_number().await.unwrap(), 2);
        }
    }

    /// The upgrade from one number to the next, not only from none.
    #[tokio::test]
    async fn a_turso_database_moves_up_and_the_older_build_is_refused() {
        for mvcc in [false, true] {
            let file = TursoFile::new("up", mvcc);
            let s = file.store().await;
            s.upgrade(&OLDER).await.unwrap();
            assert_eq!(s.schema_number().await.unwrap(), 1);
            s.upgrade(&NEWER).await.unwrap();
            assert_eq!(s.schema_number().await.unwrap(), 2);
            assert_refused(s.upgrade(&OLDER).await);
            assert_eq!(s.schema_number().await.unwrap(), 2);
        }
    }

    struct Pg {
        url: String,
        schema: String,
    }

    impl Pg {
        async fn new(name: &str) -> Option<Self> {
            let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
                assert!(
                    std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
                    "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
                );
                eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
                return None;
            };
            let schema = unique(name);
            let pg = Self { url, schema };
            pg.drop_schema().await;
            Some(pg)
        }

        async fn drop_schema(&self) {
            let sql = format!("DROP SCHEMA IF EXISTS {} CASCADE", self.schema);
            self.sql(sql).await;
        }

        async fn sql(&self, sql: String) {
            let mut raw = PgConnection::connect(&self.url).await.unwrap();
            sqlx::query(AssertSqlSafe(sql))
                .execute(&mut raw)
                .await
                .unwrap();
        }

        async fn store(&self) -> PgStore {
            PgStore::open_in_schema(&self.url, &self.schema)
                .await
                .unwrap()
        }

        /// Leaves the database as a build from before the number made it.
        async fn forget_number(&self) {
            let sql = format!("DROP TABLE {}.schema_version", self.schema);
            self.sql(sql).await;
        }

        /// Every column of a task, read from the row itself: `get_task` needs all the tables.
        async fn task_row(&self, id: &str) -> String {
            let mut raw = PgConnection::connect(&self.url).await.unwrap();
            let sql = format!(
                "SELECT row_to_json(t)::text FROM {}.tasks t WHERE id = $1",
                self.schema
            );
            sqlx::query_scalar(AssertSqlSafe(sql))
                .bind(id)
                .fetch_one(&mut raw)
                .await
                .unwrap()
        }

        /// Asks `sql`, which counts something in the schema `$1`, until it gives `wanted`.
        async fn wait_for(&self, sql: &str, wanted: i64) {
            let mut raw = PgConnection::connect(&self.url).await.unwrap();
            let asking = async {
                loop {
                    let got: i64 = sqlx::query_scalar(AssertSqlSafe(sql))
                        .bind(&self.schema)
                        .fetch_one(&mut raw)
                        .await
                        .unwrap();
                    if got == wanted {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            let asked = tokio::time::timeout(Duration::from_secs(20), asking).await;
            asked.unwrap_or_else(|_| panic!("never {wanted}: {sql}"));
        }

        async fn number(&self) -> i64 {
            let mut raw = PgConnection::connect(&self.url).await.unwrap();
            let sql = format!("SELECT version FROM {}.schema_version", self.schema);
            sqlx::query_scalar(AssertSqlSafe(sql))
                .fetch_one(&mut raw)
                .await
                .unwrap()
        }
    }

    #[tokio::test]
    async fn two_builds_that_start_together_on_postgres_never_lower_the_number() {
        for _ in 0..40 {
            let Some(pg) = Pg::new("together").await else {
                return;
            };
            let (older, newer) = (pg.store().await, pg.store().await);
            let (old, new) = tokio::join!(older.upgrade(&OLDER), newer.upgrade(&NEWER));
            new.unwrap();
            if old.is_err() {
                assert_refused(old);
            }
            assert_eq!(pg.number().await, 2);
            pg.drop_schema().await;
        }
    }

    /// The older build has read "no number" and waits for the lock while the newer one
    /// upgrades. A database that defaults to a stricter isolation level changes nothing.
    #[tokio::test]
    async fn a_postgres_upgrade_reads_the_number_again_once_it_has_the_lock() {
        for level in ["read committed", "repeatable read", "serializable"] {
            let Some(pg) = Pg::new("waited").await else {
                return;
            };
            let newer = pg.store().await;
            newer.hold().await.unwrap();
            let sep = if pg.url.contains('?') { '&' } else { '?' };
            let level = level.replace(' ', "%5C%20");
            let older = PgStore::open(&format!(
                "{}{sep}options=-csearch_path%3D{}%20-cdefault_transaction_isolation%3D{level}",
                pg.url, pg.schema
            ))
            .await
            .unwrap();
            let (old, ()) = tokio::join!(older.upgrade(&OLDER), async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                newer.upgrade(&NEWER).await.unwrap();
                drop(newer);
            });
            assert_refused(old);
            assert_eq!(pg.number().await, 2);
            pg.drop_schema().await;
        }
    }

    /// These steps fail if they run twice.
    #[tokio::test]
    async fn a_postgres_upgrade_runs_only_the_steps_that_are_missing() {
        const THREE: [Step; 3] = [
            &[TABLE],
            &["CREATE TABLE extra (id TEXT PRIMARY KEY)"],
            &["ALTER TABLE extra ADD COLUMN more TEXT"],
        ];
        let Some(pg) = Pg::new("up").await else {
            return;
        };
        let s = pg.store().await;
        for known in 1..=3 {
            s.upgrade(&THREE[..known]).await.unwrap();
            assert_eq!(pg.number().await, i64::try_from(known).unwrap());
        }
        assert_refused(s.upgrade(&THREE[..2]).await);
        pg.sql(format!("SELECT more FROM {}.extra", pg.schema))
            .await;
        pg.drop_schema().await;
    }

    /// Tells a program that is to be killed which schema to upgrade and where to stop.
    const KILLED_SCHEMA: &str = "CREWLOG_KILLED_SCHEMA";
    const PG_LIMITS: &str = pg_store::STEPS[2][0];
    const PG_LINKS: &str = pg_store::STEPS[3][0];
    const PG_ENDS: &str = pg_store::STEPS[5][0];
    const PG_FAILURES_0: &str = pg_store::STEPS[6][0];
    const PG_FAILURES_1: &str = pg_store::STEPS[6][1];
    const PG_FAILURES_2: &str = pg_store::STEPS[6][2];
    const WAIT: &str = "SELECT pg_sleep(1)";
    /// Upgrades from number 2 which wait at one place. The first two go to number 3 and
    /// wait before or after its one statement. The next six go to number 4 or 5 and wait
    /// before, between or after the two statements. The next four go to number 6 and wait
    /// before one of its three statements or after the last. The last four go to number 7
    /// and wait before, between or after its three statements.
    const WAITING: [&[Step]; 16] = [
        &[pg_store::STEPS[0], pg_store::STEPS[1], &[WAIT, PG_LIMITS]],
        &[pg_store::STEPS[0], pg_store::STEPS[1], &[PG_LIMITS, WAIT]],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            &[WAIT, PG_LIMITS],
            pg_store::STEPS[3],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            &[WAIT, PG_LINKS],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            &[PG_LINKS, WAIT],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            &[WAIT, PG_LIMITS],
            pg_store::STEPS[3],
            pg_store::STEPS[4],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            &[WAIT, PG_LINKS],
            pg_store::STEPS[4],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            &[PG_LINKS, WAIT],
            pg_store::STEPS[4],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            &[WAIT, PG_LIMITS],
            pg_store::STEPS[3],
            pg_store::STEPS[4],
            pg_store::STEPS[5],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            &[WAIT, PG_LINKS],
            pg_store::STEPS[4],
            pg_store::STEPS[5],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            pg_store::STEPS[3],
            pg_store::STEPS[4],
            &[WAIT, PG_ENDS],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            pg_store::STEPS[3],
            pg_store::STEPS[4],
            &[PG_ENDS, WAIT],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            pg_store::STEPS[3],
            pg_store::STEPS[4],
            pg_store::STEPS[5],
            &[WAIT, PG_FAILURES_0, PG_FAILURES_1, PG_FAILURES_2],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            pg_store::STEPS[3],
            pg_store::STEPS[4],
            pg_store::STEPS[5],
            &[PG_FAILURES_0, WAIT, PG_FAILURES_1, PG_FAILURES_2],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            pg_store::STEPS[3],
            pg_store::STEPS[4],
            pg_store::STEPS[5],
            &[PG_FAILURES_0, PG_FAILURES_1, WAIT, PG_FAILURES_2],
        ],
        &[
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            pg_store::STEPS[3],
            pg_store::STEPS[4],
            pg_store::STEPS[5],
            &[PG_FAILURES_0, PG_FAILURES_1, PG_FAILURES_2, WAIT],
        ],
    ];

    /// Not a test of its own but the program that is killed.
    #[tokio::test]
    async fn the_postgres_upgrade_that_is_killed() {
        let Ok(told) = std::env::var(KILLED_SCHEMA) else {
            return;
        };
        let (at, schema) = told.split_once(' ').unwrap();
        let url = std::env::var("HARBORMASTER_TEST_PG_URL").unwrap();
        let s = PgStore::open_in_schema(&url, schema).await.unwrap();
        let steps = WAITING[at.parse::<usize>().unwrap()];
        s.upgrade(steps).await.unwrap();
    }

    /// Kills the upgrade `WAITING[at]` while it waits and completes it. The task that was
    /// there stays as it was.
    async fn killed_while_it_waits(at: usize) {
        let Some(pg) = Pg::new("killed").await else {
            return;
        };
        let to = WAITING[at].len();
        let s = pg.store().await;
        s.upgrade(&pg_store::STEPS[..2]).await.unwrap();
        // `insert_task` reads the links, which this database does not have yet.
        pg.sql(format!(
            "INSERT INTO {}.tasks (id, title, state, version, created_at, updated_at)
             VALUES ('t', 'x', 'open', 0, 5, 5)",
            pg.schema
        ))
        .await;
        let before = pg.task_row("t").await;

        let told = format!("{at} {}", pg.schema);
        let program = start("the_postgres_upgrade_that_is_killed", KILLED_SCHEMA, &told);
        let holder = "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a USING (pid)
            WHERE l.locktype = 'advisory' AND l.granted
            AND l.objid = (SELECT oid FROM pg_namespace WHERE nspname = $1)";
        pg.wait_for(&format!("{holder} AND a.wait_event = 'PgSleep'"), 1)
            .await;
        kill(program);
        pg.wait_for(holder, 0).await;

        assert_eq!(pg.number().await, 2, "at {at}");
        let tables = "SELECT count(*) FROM pg_tables
            WHERE schemaname = $1
            AND tablename IN ('repo_limits', 'task_blockers', 'task_ends',
              'failures', 'failure_events', 'lessons')";
        pg.wait_for(tables, 0).await;
        s.upgrade(&pg_store::STEPS[..to]).await.unwrap();
        let to = i64::try_from(to).unwrap();
        assert_eq!(pg.number().await, to, "at {at}");
        let added = to.min(4) - 2 + i64::from(to >= 6) + 3 * i64::from(to >= 7);
        pg.wait_for(tables, added).await;
        assert_eq!(pg.task_row("t").await, before, "at {at}");
        if to >= 4 {
            let mut task = Task::new("t", "x");
            (task.created_at, task.updated_at) = (Some(5), Some(5));
            assert_eq!(s.get_task("t").await.unwrap(), Some(task), "at {at}");
        }
        pg.drop_schema().await;
    }

    #[tokio::test]
    async fn a_postgres_upgrade_to_the_limits_survives_kill_9_around_its_statement() {
        for at in 0..2 {
            assert_eq!(pg_store::STEPS[2].len(), 1);
            killed_while_it_waits(at).await;
        }
    }

    #[tokio::test]
    async fn a_postgres_upgrade_to_the_links_survives_kill_9_around_each_statement() {
        for at in 2..WAITING.len() {
            assert_eq!(pg_store::STEPS[2..].concat().len(), 6);
            killed_while_it_waits(at).await;
        }
    }

    #[tokio::test]
    async fn a_postgres_upgrade_that_cannot_write_its_number_changes_nothing() {
        const UNWRITABLE: [Step; 2] = [
            &[TABLE],
            &[
                "CREATE TABLE extra (id TEXT PRIMARY KEY)",
                "ALTER TABLE schema_version ADD CHECK (version < 2)",
            ],
        ];
        let Some(pg) = Pg::new("unwritten").await else {
            return;
        };
        let s = pg.store().await;
        s.upgrade(&OLDER).await.unwrap();
        let result = s.upgrade(&UNWRITABLE).await;
        assert!(matches!(result, Err(Error::Backend(_))), "{result:?}");
        assert_eq!(pg.number().await, 1);
        let mut raw = PgConnection::connect(&pg.url).await.unwrap();
        let tables: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_tables WHERE schemaname = $1 AND tablename = 'extra'",
        )
        .bind(&pg.schema)
        .fetch_one(&mut raw)
        .await
        .unwrap();
        assert_eq!(tables, 0);
        pg.drop_schema().await;
    }

    /// A claim in a repo with a limit uses both tables, `tasks` first.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_postgres_upgrade_and_claims_under_a_limit_do_not_deadlock() {
        const LIMITS_FIRST: [Step; 7] = [
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            pg_store::STEPS[3],
            pg_store::STEPS[4],
            pg_store::STEPS[5],
            &[
                "ALTER TABLE repo_limits ADD COLUMN extra TEXT",
                "ALTER TABLE tasks ADD COLUMN extra TEXT",
            ],
        ];
        for _ in 0..12 {
            let Some(pg) = Pg::new("claimers").await else {
                return;
            };
            let s = Arc::new(pg.store().await);
            s.migrate().await.unwrap();
            s.set_repo_limit("web", Some(1)).await.unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let mut claimers = Vec::new();
            for id in ["a", "b", "c"] {
                let mut new = NewTask::new(id, "x", "lead");
                new.repo = Some("web".into());
                s.create_task(&new, 0).await.unwrap();
                let (s, stop) = (Arc::clone(&s), Arc::clone(&stop));
                claimers.push(tokio::spawn(async move {
                    let mut version = 0;
                    while !stop.load(Ordering::Relaxed) {
                        match s.claim_task_leased(id, "ann", version, 0, 30).await {
                            Ok(true) => {
                                let back = s.release_task(id, "ann", version + 1, 1).await;
                                assert!(back.unwrap());
                                version += 2;
                            }
                            Ok(false) => {}
                            Err(Error::Refused { code, .. }) => assert_eq!(code, "repo_full"),
                            Err(e) => panic!("{e}"),
                        }
                    }
                    version
                }));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            pg.store().await.upgrade(&LIMITS_FIRST).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            stop.store(true, Ordering::Relaxed);
            let mut last = 0;
            for claimer in claimers {
                last = claimer.await.unwrap().max(last);
            }
            assert!(last > 0);
            pg.drop_schema().await;
        }
    }

    /// The step takes the tables in the opposite order to a creation with links, a list and a
    /// claim.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_postgres_upgrade_and_tasks_with_links_do_not_deadlock() {
        const LINKS_FIRST: [Step; 7] = [
            pg_store::STEPS[0],
            pg_store::STEPS[1],
            pg_store::STEPS[2],
            pg_store::STEPS[3],
            pg_store::STEPS[4],
            pg_store::STEPS[5],
            &[
                "ALTER TABLE task_blockers ADD COLUMN extra TEXT",
                "ALTER TABLE tasks ADD COLUMN extra TEXT",
            ],
        ];
        for _ in 0..12 {
            let Some(pg) = Pg::new("linkers").await else {
                return;
            };
            let s = Arc::new(pg.store().await);
            s.migrate().await.unwrap();
            s.insert_task("a", "x", 0).await.unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let writers: Vec<_> = (0..3)
                .map(|w| {
                    let (s, stop) = (Arc::clone(&s), Arc::clone(&stop));
                    tokio::spawn(async move {
                        let mut made = 0;
                        while !stop.load(Ordering::Relaxed) {
                            let mut new = NewTask::new(format!("{w}-{made}"), "x", "lead");
                            new.blocked_by = vec!["a".into()];
                            assert!(s.create_task(&new, 0).await.unwrap().created);
                            let waiting = s.list_tasks(Some("waiting")).await.unwrap();
                            assert!(waiting.iter().any(|t| t.id == new.id));
                            match s.claim_task_leased(&new.id, "ann", 0, 0, 30).await {
                                Err(Error::Refused { code, .. }) => assert_eq!(code, "waiting"),
                                early => panic!("{early:?}"),
                            }
                            assert!(s.remove_blocker(&new.id, "a").await.unwrap());
                            made += 1;
                        }
                        made
                    })
                })
                .collect();
            tokio::time::sleep(Duration::from_millis(100)).await;
            pg.store().await.upgrade(&LINKS_FIRST).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            stop.store(true, Ordering::Relaxed);
            let mut made = 1;
            for w in writers {
                made += w.await.unwrap();
            }
            assert_eq!(s.list_tasks(Some("open")).await.unwrap().len(), made);
            pg.drop_schema().await;
        }
    }

    /// The step takes the tables in the opposite order to a fenced note.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_postgres_upgrade_and_fenced_notes_do_not_deadlock() {
        const BOTH: [Step; 2] = [
            &[TABLE],
            &[
                "ALTER TABLE tasks ADD COLUMN extra TEXT",
                "ALTER TABLE notes ADD COLUMN extra TEXT",
            ],
        ];
        for round in 0..12 {
            let Some(pg) = Pg::new("writers").await else {
                return;
            };
            let s = Arc::new(pg.store().await);
            s.upgrade(&OLDER).await.unwrap();
            if round % 2 == 0 {
                pg.forget_number().await;
            }
            s.insert_task("t", "x", 0).await.unwrap();
            assert!(s.claim_task_leased("t", "ann", 0, 100, 30).await.unwrap());
            let stop = Arc::new(AtomicBool::new(false));
            let writers: Vec<_> = (0..3)
                .map(|w| {
                    let (s, stop) = (Arc::clone(&s), Arc::clone(&stop));
                    tokio::spawn(async move {
                        let mut written = 0;
                        while !stop.load(Ordering::Relaxed) {
                            let note = Note::new(format!("{w}-{written}"), 1, "ann", "k", "x");
                            let live = s.insert_note_fenced(&note, "t", "ann", 1, 110).await;
                            assert!(live.unwrap());
                            written += 1;
                        }
                        written
                    })
                })
                .collect();
            tokio::time::sleep(Duration::from_millis(100)).await;
            pg.store().await.upgrade(&BOTH).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            stop.store(true, Ordering::Relaxed);
            let mut written = 0;
            for w in writers {
                written += w.await.unwrap();
            }
            assert_eq!(s.count_notes().await.unwrap(), written);
            pg.drop_schema().await;
        }
    }
}
