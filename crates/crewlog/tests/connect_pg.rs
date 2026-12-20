use crewlog::{Error, connect};

#[tokio::test]
async fn a_postgres_url_with_no_server_is_a_backend_error_not_a_panic() {
    let r = connect("postgres://nobody@127.0.0.1:1/none").await;
    assert!(matches!(r, Err(Error::Backend(_))));
}
