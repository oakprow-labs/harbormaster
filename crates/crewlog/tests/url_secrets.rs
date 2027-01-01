//! No error may show a part of a database URL that may be a password.

use crewlog::{Error, connect};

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
