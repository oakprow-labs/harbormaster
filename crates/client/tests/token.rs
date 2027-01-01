//! The token call against the real server, with and without a list of tokens.

use std::net::SocketAddr;
use std::sync::Arc;

use crewlog::{Store, connect};
use harbormaster::{Access, Server, Tokens, WriterQueue};
use harbormaster_client::{Client, Error};

const PC: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const WRONG: &str = "4444444444444444444444444444444444444444444444444444444444444444";

async fn serve(access: Access) -> SocketAddr {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    let queue = WriterQueue::new(Arc::new(db));
    let server = Server::bind_with("127.0.0.1:0", queue, access)
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    addr
}

async fn with_list() -> SocketAddr {
    let entry = Tokens::entry("pc", PC).unwrap();
    serve(Access::default().with_tokens(Tokens::parse(&entry).unwrap())).await
}

fn is_unauthorized(e: &Error) -> bool {
    matches!(e, Error::Refused { code, .. } if code == "unauthorized")
}

#[tokio::test]
async fn the_token_names_the_machine_and_the_connection_then_serves() {
    let mut c = Client::connect(with_list().await).await.unwrap();
    assert_eq!(c.authenticate(PC).await.unwrap().as_deref(), Some("pc"));
    assert_eq!(c.count_notes().await.unwrap(), 0);
}

#[tokio::test]
async fn a_server_without_a_list_names_no_machine() {
    let mut c = Client::connect(serve(Access::default()).await)
        .await
        .unwrap();
    assert_eq!(c.authenticate(PC).await.unwrap(), None);
    assert_eq!(c.count_notes().await.unwrap(), 0);
}

#[tokio::test]
async fn a_wrong_token_is_refused_and_ends_the_connection() {
    let mut c = Client::connect(with_list().await).await.unwrap();
    let e = c.authenticate(WRONG).await.unwrap_err();
    assert!(is_unauthorized(&e), "{e:?}");
    assert!(!e.to_string().contains(WRONG), "{e}");
    assert!(!c.is_usable());
    assert!(matches!(c.count_notes().await, Err(Error::Interrupted)));
}

#[tokio::test]
async fn a_request_without_a_token_is_refused_and_ends_the_connection() {
    let mut c = Client::connect(with_list().await).await.unwrap();
    let e = c.count_notes().await.unwrap_err();
    assert!(is_unauthorized(&e), "{e:?}");
    assert!(!c.is_usable());
}
