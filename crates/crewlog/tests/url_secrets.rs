//! No error may show a part of a database URL that may be a password.

use crewlog::{Error, PgStore, Store, TursoStore, connect};
use sqlx::{AssertSqlSafe, Connection, PgConnection};

const STARTS: &str = "it starts with turso://, sqlite://, postgres:// or postgresql://";

async fn refused(url: &str) -> Error {
    let Err(e) = connect(url).await else {
        panic!("{url} opened");
    };
    let shown = format!("{e} {e:?}");
    assert!(!shown.contains("MADEUP"), "{url}: {shown}");
    e
}

async fn config(url: &str, says: &str) {
    let e = refused(url).await;
    assert!(matches!(e, Error::Config(_)), "{url}: {e:?}");
    assert!(e.to_string().contains(says), "{url}: {e}");
}

#[tokio::test]
async fn a_url_without_a_scheme_is_not_shown() {
    for url in [
        "postgres:/u:MADEUP@host/db",
        "u:MADEUP@host/db",
        "MADEUP",
        "postgres:u:p@host/db?password=MADEUP",
    ] {
        config(url, "the database URL has no scheme").await;
        config(url, STARTS).await;
    }
}

#[tokio::test]
async fn an_unknown_scheme_is_not_shown() {
    for url in ["u:MADEUP@h://x", "MADEUP://x", "mysql://u:MADEUP@host/db"] {
        config(url, "the database URL has an unknown scheme").await;
        config(url, STARTS).await;
    }
}

#[tokio::test]
async fn an_unknown_option_is_not_shown() {
    for url in [
        "turso:///x?u:MADEUP",
        "turso://:memory:?authToken=MADEUP",
        "sqlite://:memory:?MADEUP",
        "turso://:memory:?mvcc&password=MADEUP",
    ] {
        config(url, "unknown URL option; the only one is ?mvcc").await;
    }
    config(
        "turso://:memory:?mvcc=MADEUP",
        "the URL option mvcc takes no value",
    )
    .await;
}

#[tokio::test]
async fn a_turso_path_that_looks_like_a_url_is_not_shown() {
    for url in [
        "turso://u:MADEUP@host/db",
        "sqlite://u:MADEUP@host:5432/db",
        "turso://u:MADEUP@host/db?mvcc",
        "turso://postgres://u:MADEUP@host/db",
        "turso://no-such-folder/x?password=MADEUP?mvcc",
        "turso://u%40x:MADEUP@host/db",
    ] {
        let e = refused(url).await;
        assert!(matches!(e, Error::Backend(_)), "{url}: {e:?}");
        let says = "its path looks like a database URL";
        assert!(e.to_string().contains(says), "{url}: {e}");
    }
}

/// Each is in a folder that does not exist, so none opens.
#[tokio::test]
async fn a_turso_path_with_an_unusual_url_shape_is_not_shown() {
    for url in [
        "turso://u:/MADEUP@h/db",
        "turso://u:\\MADEUP@h/db",
        "turso://u%3AMADEUP%40h/db",
        "turso://no-such-folder/MADEUP%40h",
        "turso://no-such-folder/postgres:/u:MADEUP",
        "turso://no-such-folder/postgresql:MADEUP",
        "turso://no-such-folder/POSTGRES:/u:MADEUP",
        "turso://no-such-folder/turso:/u:MADEUP",
        "turso://no-such-folder/sqlite:u:MADEUP",
        "turso://no-such-folder/x?MADEUP?mvcc",
        "turso://no-such-folder/password=MADEUP",
    ] {
        let e = refused(url).await;
        let says = "its path looks like a database URL";
        assert!(e.to_string().contains(says), "{url}: {e}");
    }
    let e = refused_showing("turso://no-such-folder/me@work").await;
    assert!(!e.contains("looks like a database URL"), "{e}");
}

async fn refused_showing(url: &str) -> String {
    match connect(url).await {
        Ok(_) => panic!("{url} opened"),
        Err(e) => e.to_string(),
    }
}

/// The server's own reason repeats names and options from the URL. Runs only with
/// `HARBORMASTER_TEST_PG_URL`.
#[tokio::test]
async fn a_url_that_a_postgres_server_refuses_shows_no_password() {
    let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
        return;
    };
    let sep = if url.contains('?') { '&' } else { '?' };
    for (query, says) in [
        ("user=MADEUP", None),
        ("dbname=MADEUP", Some("no such database")),
        ("options=-c%20MADEUP%3D1", Some("refused an option")),
        ("options=MADEUP", Some("refused an option")),
        ("options=-c%20role%3DMADEUP", Some("refused an option")),
        (
            "options=-c%20default_transaction_isolation%3DMADEUP",
            Some("refused an option"),
        ),
    ] {
        let url = format!("{url}{sep}{query}");
        let e = refused(&url).await;
        assert!(matches!(e, Error::Backend(_)), "{query}: {e:?}");
        let said = e.to_string();
        assert!(said.contains("SQLSTATE "), "{query}: {said}");
        // Which refusal an unknown user gets depends on how the server checks logins.
        let says = says.unwrap_or("refused the login");
        assert!(said.contains(says), "{query}: {said}");
    }
}

/// None of these has a server to answer it.
#[tokio::test]
async fn a_postgres_url_that_fails_shows_no_password() {
    for scheme in ["postgres", "postgresql"] {
        for rest in [
            "MADEUP@127.0.0.1:1/db",
            "u:MADEUP@127.0.0.1:1/db",
            "u:MADEUP%40%3A%2F@127.0.0.1:1/db",
            "u:p@MADEUP.invalid:1/db",
            "u:p@127.0.0.1:MADEUP/db",
            "u:p@127.0.0.1:1/MADEUP",
            "u:p@127.0.0.1:1/db?password=MADEUP",
            "u:p@127.0.0.1:1/db?port=MADEUP",
            "u:p@127.0.0.1:1/db?sslmode=MADEUP",
            "u:p@127.0.0.1:1/db?sslnegotiation=MADEUP",
            "u:p@127.0.0.1:1/db?statement-cache-capacity=MADEUP",
            "u:p@127.0.0.1:1/db?MADEUP=1",
            "u:12/MADEUP@127.0.0.1:1/db",
            "u:MADEUP/x@127.0.0.1:1/db",
            "u:MADEUP#x@127.0.0.1:1/db",
            "u:MADEUP?x@127.0.0.1:1/db",
            "u:MADEUP@[::1/db",
            "u:MADEUP@",
            ":MADEUP",
        ] {
            let url = format!("{scheme}://{rest}");
            let e = refused(&url).await;
            assert!(matches!(e, Error::Backend(_)), "{url}: {e:?}");
        }
    }
}

/// The lock has a connection of its own, which the server can refuse when the first one
/// was accepted. Runs only with `HARBORMASTER_TEST_PG_URL`.
#[tokio::test]
async fn a_refused_lock_connection_names_nothing_from_the_url() {
    let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
        return;
    };
    let role = format!("madeup_role_{}", std::process::id());
    let mut admin = PgConnection::connect(&url).await.unwrap();
    let create = format!("CREATE ROLE {role} LOGIN PASSWORD 'MADEUP' CONNECTION LIMIT 1");
    sqlx::raw_sql(AssertSqlSafe(create))
        .execute(&mut admin)
        .await
        .unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    let store = PgStore::open(&format!("{url}{sep}user={role}&password=MADEUP")).await;
    let held = match &store {
        Ok(store) => store.hold().await,
        Err(e) => panic!("{e}"),
    };
    drop(store);
    // The server may take a moment to end the role's connection.
    let end = format!(
        "SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity WHERE usename = '{role}';
         DROP ROLE {role}"
    );
    sqlx::raw_sql(AssertSqlSafe(end))
        .execute(&mut admin)
        .await
        .unwrap();
    let e = held.unwrap_err();
    assert!(matches!(e, Error::NotHeld(_)), "{e:?}");
    let said = format!("{e} {e:?}");
    assert!(!said.to_ascii_lowercase().contains("madeup"), "{said}");
    assert!(said.contains("too many connections"), "{said}");
    assert!(said.contains("SQLSTATE 53300"), "{said}");
}

/// A password with a `/` that is not percent-encoded ends the host early, and the rest of it
/// is read as the database. Runs only with `HARBORMASTER_TEST_PG_URL`.
#[tokio::test]
async fn the_place_of_a_board_names_no_part_of_a_misplaced_password() {
    let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
        return;
    };
    let honest = PgStore::open(&url).await.unwrap().location().await.unwrap();
    assert!(honest.starts_with("database "), "{honest}");
    assert!(honest.contains(" on "), "{honest}");

    let mut admin = PgConnection::connect(&url).await.unwrap();
    let pid = std::process::id();
    let sep = if url.contains('?') { '&' } else { '?' };
    for (name, query) in [
        (
            format!("MADEUP_{pid}@h/db"),
            format!("dbname=MADEUP_{pid}@h/db"),
        ),
        (
            format!("MADEUP_{pid}@h"),
            format!("dbname=MADEUP_{pid}%40h"),
        ),
        (format!("MADEUP_{pid}"), format!("dbname=MADEUP_{pid}&x@h")),
        (
            format!("password=MADEUP_{pid}"),
            format!("dbname=password%3DMADEUP_{pid}"),
        ),
    ] {
        let create = format!("CREATE DATABASE \"{name}\"");
        sqlx::raw_sql(AssertSqlSafe(create))
            .execute(&mut admin)
            .await
            .unwrap();
        let store = PgStore::open(&format!("{url}{sep}{query}")).await;
        let said = match &store {
            Ok(store) => store.location().await,
            Err(e) => panic!("{query}: {e}"),
        };
        drop(store);
        let remove = format!("DROP DATABASE \"{name}\" WITH (FORCE)");
        sqlx::raw_sql(AssertSqlSafe(remove))
            .execute(&mut admin)
            .await
            .unwrap();
        let said = said.unwrap();
        assert!(!said.contains("MADEUP"), "{query}: {said}");
        assert!(said.contains("is not named"), "{query}: {said}");
    }
}

/// sqlx keeps the host of a URL as it was typed, and `hostaddr` lets such a URL connect. Runs
/// only with `HARBORMASTER_TEST_PG_URL`, for a server on this machine.
#[tokio::test]
async fn the_place_of_a_board_names_no_host_that_may_hold_a_password() {
    let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
        return;
    };
    let sep = if url.contains('?') { '&' } else { '?' };
    for host in ["u%253AMADEUP%2540h", "u%3AMADEUP%40h", "MADEUP%2540h"] {
        let query = format!("host={host}&hostaddr=127.0.0.1");
        let store = PgStore::open(&format!("{url}{sep}{query}")).await;
        let said = match store {
            Ok(store) => store.location().await.unwrap(),
            Err(e) => panic!("{query}: {e}"),
        };
        assert!(!said.contains("MADEUP"), "{query}: {said}");
        assert!(said.contains("is not named"), "{query}: {said}");
    }
}

/// A file that was made without MVCC is refused by its path, which is not shown. `%40` stands
/// for `@`, and a file name may hold it on every system.
#[tokio::test]
async fn a_refusal_to_switch_to_mvcc_does_not_show_a_path_that_looks_like_a_url() {
    let name = format!("crewlog-secret-mvcc-{}", std::process::id());
    let folder = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("u%40MADEUP");
    let path = file.to_str().unwrap();
    {
        let store = TursoStore::open(path).await.unwrap();
        store.migrate().await.unwrap();
    }
    let opened = connect(&format!("turso://{path}?mvcc")).await;
    std::fs::remove_dir_all(&folder).unwrap();
    let Err(e) = opened else {
        panic!("{path} opened");
    };
    assert!(matches!(e, Error::Config(_)), "{e:?}");
    let said = format!("{e} {e:?}");
    assert!(!said.contains("MADEUP"), "{said}");
    assert!(
        said.contains("its path looks like a database URL"),
        "{said}"
    );
}

/// The server for a test that needs one, or `None` after saying that it is skipped.
fn server() -> Option<String> {
    let url = std::env::var("HARBORMASTER_TEST_PG_URL").ok();
    if url.is_none() {
        skip("HARBORMASTER_TEST_PG_URL is not set");
    }
    url
}

fn skip(why: &str) {
    assert!(
        std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
        "HARBORMASTER_REQUIRE_PG is set but {why}"
    );
    eprintln!("skipping: {why}");
}

fn with(url: &str, query: &str) -> String {
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}{query}")
}

async fn run(admin: &mut PgConnection, sql: String) {
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(admin)
        .await
        .unwrap();
}

/// SCRAM cannot prepare such a password, and sqlx's reason names the character.
#[tokio::test]
async fn a_password_that_cannot_be_used_to_log_in_is_not_described() {
    let Some(url) = server() else { return };
    let role = format!("madeup_emoji_{}", std::process::id());
    let mut admin = PgConnection::connect(&url).await.unwrap();
    let create = format!("CREATE ROLE {role} LOGIN PASSWORD 'MADEUP\u{1f511}'");
    run(&mut admin, create).await;
    let query = format!("user={role}&password=MADEUP%F0%9F%94%91");
    let opened = PgStore::open(&with(&url, &query)).await.map(drop);
    run(&mut admin, format!("DROP ROLE {role}")).await;
    let Err(e) = opened else {
        return skip("the server lets a role in without a password check");
    };
    let said = format!("{e} {e:?}");
    for part in ["\u{1f511}", "1f511", "saslprep", "MADEUP"] {
        assert!(!said.contains(part), "{said}");
    }
    assert!(said.contains("password"), "{said}");
}

/// Postgres's words for ending or refusing a connection name the role.
#[tokio::test]
async fn a_login_that_is_refused_after_the_start_names_nothing_from_the_url() {
    let Some(url) = server() else { return };
    let pid = std::process::id();
    let (role, database) = (format!("madeup_gone_{pid}"), format!("madeup_db_{pid}"));
    let mut admin = PgConnection::connect(&url).await.unwrap();
    let create = format!("CREATE ROLE {role} LOGIN PASSWORD 'MADEUP'");
    run(&mut admin, create).await;
    run(&mut admin, format!("CREATE DATABASE {database}")).await;
    let query = format!("user={role}&password=MADEUP&dbname={database}");
    let store = PgStore::open(&with(&url, &query)).await;
    let listed = match &store {
        Ok(store) => {
            let end = format!(
                "ALTER ROLE {role} NOLOGIN;
                 SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity
                 WHERE usename = '{role}'"
            );
            run(&mut admin, end).await;
            Some(store.list_tasks(None).await)
        }
        Err(_) => None,
    };
    let opened = store.map(drop);
    run(&mut admin, format!("DROP DATABASE {database} WITH (FORCE)")).await;
    run(&mut admin, format!("DROP ROLE {role}")).await;
    opened.unwrap();
    let e = listed.unwrap().unwrap_err();
    let said = format!("{e} {e:?}");
    assert!(!said.contains("madeup"), "{said}");
    assert!(said.contains("SQLSTATE "), "{said}");
}

/// A connection that Postgres ends in the middle of a query.
#[tokio::test]
async fn a_connection_that_the_server_ends_gives_our_words() {
    let Some(url) = server() else { return };
    let schema = format!("madeup_ended_{}", std::process::id());
    let mut admin = PgConnection::connect(&url).await.unwrap();
    let store = PgStore::open_in_schema(&url, &schema).await.unwrap();
    store.migrate().await.unwrap();
    let lock = format!("BEGIN; LOCK TABLE {schema}.tasks IN ACCESS EXCLUSIVE MODE");
    run(&mut admin, lock).await;
    let end = async {
        let end = format!(
            "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
             WHERE wait_event_type = 'Lock' AND pid <> pg_backend_pid()
               AND pg_backend_pid() = ANY(pg_blocking_pids(pid))"
        );
        for _ in 0..400 {
            let ended: i64 = sqlx::query_scalar(AssertSqlSafe(end.clone()))
                .fetch_one(&mut admin)
                .await
                .unwrap();
            if ended > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        run(&mut admin, "ROLLBACK".into()).await;
    };
    let (listed, ()) = tokio::join!(store.list_tasks(None), end);
    drop(store);
    run(&mut admin, format!("DROP SCHEMA {schema} CASCADE")).await;
    let said = listed.unwrap_err().to_string();
    assert!(said.contains("ended the connection"), "{said}");
    assert!(said.contains("SQLSTATE 57P01"), "{said}");
    assert!(!said.contains("administrator"), "{said}");
}

/// Postgres's words about a query stay: they say what is wrong with the database.
#[tokio::test]
async fn a_failed_query_still_says_what_postgres_says() {
    let Some(url) = server() else { return };
    let schema = format!("renamed_{}", std::process::id());
    let mut admin = PgConnection::connect(&url).await.unwrap();
    let store = PgStore::open_in_schema(&url, &schema).await.unwrap();
    store.migrate().await.unwrap();
    let rename = format!("ALTER TABLE {schema}.tasks RENAME TO tasks_gone");
    run(&mut admin, rename).await;
    let listed = store.list_tasks(None).await;
    drop(store);
    run(&mut admin, format!("DROP SCHEMA {schema} CASCADE")).await;
    let said = listed.unwrap_err().to_string();
    assert!(said.contains("relation \"tasks\" does not exist"), "{said}");
}

#[tokio::test]
async fn a_store_in_a_schema_names_no_place_after_a_late_at_sign() {
    let Some(url) = server() else { return };
    let schema = format!("late_at_{}", std::process::id());
    let mut admin = PgConnection::connect(&url).await.unwrap();
    let mut said = Vec::new();
    for name in ["a@b", "a%40b"] {
        let url = with(&url, &format!("application_name={name}"));
        let store = PgStore::open_in_schema(&url, &schema).await.unwrap();
        said.push(store.location().await.unwrap());
    }
    run(&mut admin, format!("DROP SCHEMA {schema}")).await;
    for said in said {
        assert!(said.contains("is not named"), "{said}");
    }
}
