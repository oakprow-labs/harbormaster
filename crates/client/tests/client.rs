use std::sync::Arc;

use crewlog::{Store, connect};
use harbormaster::{Server, WriterQueue};
use harbormaster_client::{Client, Error, Note};

async fn start() -> Client {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    let server = Server::bind("127.0.0.1:0", WriterQueue::new(Arc::new(db)))
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    Client::connect(addr).await.unwrap()
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .try_into()
        .unwrap()
}

#[tokio::test]
async fn notes_round_trip_and_can_be_counted_and_searched() {
    let mut c = start().await;
    c.insert_note(&Note::new("n1", 5, "a", "decision", "use plain WAL"))
        .await
        .unwrap();
    c.insert_note(&Note::new("n2", 6, "b", "observation", "mvcc is opt-in"))
        .await
        .unwrap();
    let n = c.get_note("n1").await.unwrap().unwrap();
    assert_eq!((n.id.as_str(), n.ts, n.author.as_str()), ("n1", 5, "a"));
    assert_eq!(n.body, "use plain WAL");
    assert!(c.get_note("zz").await.unwrap().is_none());
    assert_eq!(c.count_notes().await.unwrap(), 2);
    let hits = c.search_notes("WAL").await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "n1");
    assert_eq!(c.search_notes_pattern("%opt-in").await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_repeated_note_id_is_a_no_op_and_the_first_note_stays() {
    let mut c = start().await;
    c.insert_note(&Note::new("n1", 1, "a", "k", "first"))
        .await
        .unwrap();
    c.insert_note(&Note::new("n1", 2, "b", "k", "second"))
        .await
        .unwrap();
    assert_eq!(c.count_notes().await.unwrap(), 1);
    assert_eq!(c.get_note("n1").await.unwrap().unwrap().body, "first");
}

#[tokio::test]
async fn tasks_are_claimed_with_a_version_check() {
    let mut c = start().await;
    c.insert_task("t1", "write the client").await.unwrap();
    let t = c.get_task("t1").await.unwrap().unwrap();
    assert_eq!((t.state.as_str(), t.version), ("open", 0));
    assert_eq!(t.owner, None);
    assert_eq!(t.lease_until, None);
    assert!(!c.claim_task("t1", "a", 7).await.unwrap(), "stale version");
    assert!(c.claim_task("t1", "a", 0).await.unwrap());
    let t = c.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (t.state.as_str(), t.owner.as_deref(), t.version),
        ("claimed", Some("a"), 1)
    );
    assert!(c.get_task("nope").await.unwrap().is_none());
}

#[tokio::test]
async fn a_lease_is_claimed_renewed_and_reclaimed_once_expired() {
    let mut c = start().await;
    c.insert_task("t1", "x").await.unwrap();
    assert!(c.claim_task_leased("t1", "a", 0, 3600).await.unwrap());
    let until = c
        .get_task("t1")
        .await
        .unwrap()
        .unwrap()
        .lease_until
        .unwrap();
    assert!(until > now(), "the lease runs into the future");
    assert!(c.renew_lease("t1", "a", 7200).await.unwrap());
    assert!(
        !c.renew_lease("t1", "b", 7200).await.unwrap(),
        "only the owner renews"
    );
    assert!(
        !c.reclaim_expired("t1", "b", 60).await.unwrap(),
        "a live lease cannot be reclaimed"
    );

    c.insert_task("t2", "y").await.unwrap();
    assert!(c.claim_task_leased("t2", "a", 0, 0).await.unwrap());
    assert!(
        c.reclaim_expired("t2", "b", 60).await.unwrap(),
        "ttl 0 is expired at once"
    );
    let t = c.get_task("t2").await.unwrap().unwrap();
    assert_eq!(t.owner.as_deref(), Some("b"));
}

#[tokio::test]
async fn a_negative_ttl_is_a_server_error() {
    let mut c = start().await;
    c.insert_task("t1", "x").await.unwrap();
    let err = c.claim_task_leased("t1", "a", 0, -1).await.unwrap_err();
    assert!(matches!(err, Error::Server(_)), "{err:?}");
    assert_eq!(
        c.count_notes().await.unwrap(),
        0,
        "the connection stays usable"
    );
}

#[tokio::test]
async fn a_closed_server_connection_is_an_io_or_protocol_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (s, _) = listener.accept().await.unwrap();
        drop(s);
    });
    let mut c = Client::connect(addr).await.unwrap();
    let err = c.count_notes().await.unwrap_err();
    assert!(matches!(err, Error::Io(_) | Error::Closed), "{err:?}");
}

#[tokio::test]
async fn connecting_to_nothing_fails() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    assert!(matches!(Client::connect(addr).await, Err(Error::Io(_))));
}

async fn slow_stub() -> std::net::SocketAddr {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (r, mut w) = stream.into_split();
        let mut lines = BufReader::new(r).lines();
        while let Some(line) = lines.next_line().await.unwrap() {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            let reply = if line.contains("count_notes") {
                "{\"count\":1}\n"
            } else {
                "{\"count\":2}\n"
            };
            w.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    addr
}

#[tokio::test]
async fn a_call_dropped_mid_flight_poisons_the_client_instead_of_misreading_replies() {
    let mut c = Client::connect(slow_stub().await).await.unwrap();
    let timed_out =
        tokio::time::timeout(std::time::Duration::from_millis(50), c.count_notes()).await;
    assert!(timed_out.is_err());
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let next = tokio::time::timeout(std::time::Duration::from_secs(5), c.count_notes())
        .await
        .expect("a poisoned client must fail at once, not wait");
    assert!(matches!(next, Err(Error::Interrupted)), "got {next:?}");
}
