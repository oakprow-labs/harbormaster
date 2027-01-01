use std::sync::Arc;
use std::time::Duration;

use crewlog::{Db, Link, NewTask, Snapshot, Store, Task, connect};
use harbormaster::{Server, WriterQueue};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

struct Client {
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
}

impl Client {
    async fn connect(addr: std::net::SocketAddr) -> Self {
        let (r, w) = TcpStream::connect(addr).await.unwrap().into_split();
        Self {
            reader: BufReader::new(r),
            writer: w,
        }
    }

    async fn raw(&mut self, line: &str) -> Value {
        self.writer.write_all(line.as_bytes()).await.unwrap();
        self.writer.write_all(b"\n").await.unwrap();
        let mut reply = String::new();
        self.reader.read_line(&mut reply).await.unwrap();
        serde_json::from_str(&reply).unwrap()
    }

    async fn ask(&mut self, req: Value) -> Value {
        self.raw(&req.to_string()).await
    }
}

async fn database() -> Arc<Db> {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    Arc::new(db)
}

async fn serve(db: Arc<Db>) -> std::net::SocketAddr {
    let server = Server::bind("127.0.0.1:0", WriterQueue::new(db))
        .await
        .unwrap();
    let addr = server.local_addr();
    assert!(addr.ip().is_loopback());
    tokio::spawn(server.serve());
    addr
}

async fn start() -> Client {
    Client::connect(serve(database().await).await).await
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// The `updated_at` of `task`, which must lie between `before` and now.
fn changed_since(before: i64, task: &Value) -> i64 {
    let changed = task["updated_at"].as_i64().unwrap();
    assert!((before..=unix_now()).contains(&changed), "{task}");
    changed
}

#[tokio::test]
async fn notes_can_be_inserted_fetched_counted_and_searched() {
    let mut c = start().await;
    let r = c
        .ask(json!({"op":"insert_note","id":"n1","ts":5,"author":"a","kind":"decision","body":"use plain WAL"}))
        .await;
    assert_eq!(r["ok"], true);
    let r = c.ask(json!({"op":"get_note","id":"n1"})).await;
    assert_eq!(r["note"]["body"], "use plain WAL");
    assert_eq!(
        c.ask(json!({"op":"get_note","id":"zz"})).await["note"],
        Value::Null
    );
    assert_eq!(c.ask(json!({"op":"count_notes"})).await["count"], 1);
    let r = c.ask(json!({"op":"search_notes","keyword":"WAL"})).await;
    assert_eq!(r["notes"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn recent_notes_are_newest_first_with_filters_and_a_limit() {
    let mut c = start().await;
    for i in 1..=25 {
        let author = if i % 2 == 0 { "ann" } else { "bob" };
        let kind = if i % 3 == 0 {
            "decision"
        } else {
            "observation"
        };
        let insert = json!({"op":"insert_note","id":format!("n{i:02}"),"ts":i,
            "author":author,"kind":kind,"body":"x"});
        assert_eq!(c.ask(insert).await, json!({"ok": true}));
    }
    let ids = |r: &Value| -> Vec<String> {
        r["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let all = c.ask(json!({"op":"list_recent_notes"})).await;
    let got = ids(&all);
    assert_eq!(got.len(), 20);
    assert_eq!(got[0], "n25");
    assert_eq!(got[19], "n06");

    let r = c.ask(json!({"op":"list_recent_notes","limit":3})).await;
    assert_eq!(ids(&r), ["n25", "n24", "n23"]);
    let r = c
        .ask(json!({"op":"list_recent_notes","author":"ann","limit":4}))
        .await;
    assert_eq!(ids(&r), ["n24", "n22", "n20", "n18"]);
    let r = c
        .ask(json!({"op":"list_recent_notes","kind":"decision","limit":4}))
        .await;
    assert_eq!(ids(&r), ["n24", "n21", "n18", "n15"]);
    let r = c
        .ask(json!({"op":"list_recent_notes","author":"ann","kind":"decision","limit":3}))
        .await;
    assert_eq!(ids(&r), ["n24", "n18", "n12"]);
    let r = c
        .ask(json!({"op":"list_recent_notes","author":"nobody"}))
        .await;
    assert_eq!(ids(&r), Vec::<String>::new());
    let r = c
        .ask(json!({"op":"list_recent_notes","kind":"other"}))
        .await;
    assert_eq!(ids(&r), Vec::<String>::new());
    let r = c.ask(json!({"op":"list_recent_notes","limit":0})).await;
    assert_eq!(ids(&r), Vec::<String>::new());
    let r = c
        .ask(json!({"op":"list_recent_notes","author":null,"kind":null,"limit":null}))
        .await;
    assert_eq!(ids(&r), got);
    let r = c.ask(json!({"op":"list_recent_notes","limit":200})).await;
    assert_eq!(ids(&r).len(), 25);

    for limit in [-1, 201, i64::MAX] {
        let r = c.ask(json!({"op":"list_recent_notes","limit":limit})).await;
        assert_eq!(r["code"], "invalid", "{limit}: {r}");
        assert!(r["error"].as_str().unwrap().contains("limit"), "{r}");
    }
    let before = c.ask(json!({"op":"count_notes"})).await;
    for (request, says) in [
        (
            json!({"op":"list_recent_notes","limit":1.5}),
            "invalid type",
        ),
        (json!({"op":"list_recent_notes","author":5}), "invalid type"),
        (
            json!({"op":"list_recent_notes","kind":null,"extra":true}),
            "unknown field `extra`",
        ),
    ] {
        let r = c.ask(request).await;
        let text = r["error"].as_str().unwrap();
        assert!(
            text.starts_with("bad request: ") && text.contains(says),
            "{r}"
        );
        assert_eq!(r.get("code"), None, "{r}");
    }
    assert_eq!(c.ask(json!({"op":"count_notes"})).await, before);
}

/// A note can be almost 1 MiB, so the list has only the start of each body.
#[tokio::test]
async fn recent_notes_have_the_start_of_each_body_and_its_length() {
    let mut c = start().await;
    let body = "z".repeat(900_000);
    let insert =
        json!({"op":"insert_note","id":"big","ts":7,"author":"ann","kind":"k","body":body});
    assert_eq!(c.ask(insert).await, json!({"ok": true}));
    let mut r = c.ask(json!({"op":"list_recent_notes"})).await;
    let arrived = r["notes"][0]["received_at"].take();
    assert!(arrived.is_i64(), "{arrived}");
    let wanted = json!({"notes":[{"id":"big","ts":7,"author":"ann","kind":"k","task":null,
        "received_at":null,"body_start":"z".repeat(200),"body_bytes":900_000}]});
    assert_eq!(r, wanted);

    let task = json!({"op":"insert_task","id":"t1","title":"x"});
    assert_eq!(c.ask(task).await, json!({"ok": true}));
    let insert = json!({"op":"insert_note_on_task","id":"on-task","ts":8,"author":"ann",
        "kind":"k","body":"x","task":"t1"});
    assert_eq!(c.ask(insert).await, json!({"ok": true}));
    let r = c.ask(json!({"op":"list_recent_notes","limit":1})).await;
    assert_eq!(r["notes"][0]["task"], "t1", "{r}");
}

#[tokio::test]
async fn a_recent_note_says_when_the_server_got_it_not_when_it_was_written() {
    let mut c = start().await;
    let before = unix_now();
    c.ask(json!({"op":"insert_note","id":"n1","ts":5,"author":"a","kind":"k","body":"x"}))
        .await;
    let after = unix_now();
    let r = c.ask(json!({"op":"list_recent_notes"})).await;
    let note = &r["notes"][0];
    assert_eq!(note["ts"], 5, "{r}");
    let received = note["received_at"].as_i64().unwrap();
    assert!((before..=after).contains(&received), "{r}");
}

#[tokio::test]
async fn last_notes_are_the_last_of_each_task() {
    let mut c = start().await;
    for task in ["t1", "t2", "t3"] {
        let made = c
            .ask(json!({"op":"insert_task","id":task,"title":"x"}))
            .await;
        assert_eq!(made, json!({"ok": true}));
    }
    for (id, task, ts, body) in [
        ("old", "t1", 1, "old"),
        ("new", "t1", 2, "new"),
        ("tie-a", "t2", 5, "a"),
        ("tie-b", "t2", 5, "b"),
    ] {
        let insert = json!({"op":"insert_note_on_task","id":id,"ts":ts,
            "author":"ann","kind":"k","body":body,"task":task});
        assert_eq!(c.ask(insert).await, json!({"ok": true}));
    }
    let loose = json!({"op":"insert_note","id":"loose","ts":99,
        "author":"ann","kind":"k","body":"loose"});
    assert_eq!(c.ask(loose).await, json!({"ok": true}));

    let r = c.ask(json!({"op":"list_last_notes"})).await;
    let notes = r["notes"].as_array().unwrap();
    let ids: Vec<_> = notes.iter().map(|n| n["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["tie-b", "new"]);
    assert_eq!(notes[0]["task"], "t2");
    assert_eq!(notes[0]["body_start"], "b");
    assert_eq!(notes[1]["task"], "t1");
    assert_eq!(notes[1]["body_start"], "new");

    let bad = c.ask(json!({"op":"list_last_notes","extra":true})).await;
    let text = bad["error"].as_str().unwrap();
    assert!(text.contains("unknown field `extra`"), "{bad}");
}

#[tokio::test]
async fn last_notes_are_not_cut_at_the_limit_of_the_recent_notes() {
    let mut c = start().await;
    for i in 0..201 {
        let task = format!("t{i:03}");
        let made = c
            .ask(json!({"op":"insert_task","id":task,"title":"x"}))
            .await;
        assert_eq!(made, json!({"ok": true}));
        let insert = json!({"op":"insert_note_on_task","id":format!("n{i:03}"),"ts":i,
            "author":"ann","kind":"k","body":"b","task":task});
        assert_eq!(c.ask(insert).await, json!({"ok": true}));
    }
    let r = c.ask(json!({"op":"list_last_notes"})).await;
    let notes = r["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 201);
    assert_eq!(notes[200]["id"], "n000");
}

#[tokio::test]
async fn recent_notes_break_ties_by_id_and_keep_negative_times() {
    let mut c = start().await;
    for (id, ts, author, kind) in [
        ("a", -5, "ann", "decision"),
        ("b", 0, "ann", "decision"),
        ("c", 0, "bob", "decision"),
        ("d", -5, "bob", "handoff"),
    ] {
        let insert = json!({"op":"insert_note","id":id,"ts":ts,
            "author":author,"kind":kind,"body":"x"});
        assert_eq!(c.ask(insert).await, json!({"ok": true}));
    }
    let ids = |r: &Value| -> Vec<String> {
        r["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let r = c.ask(json!({"op":"list_recent_notes"})).await;
    assert_eq!(ids(&r), ["c", "b", "d", "a"]);
    let r = c
        .ask(json!({"op":"list_recent_notes","author":"ann"}))
        .await;
    assert_eq!(ids(&r), ["b", "a"]);
    let r = c
        .ask(json!({"op":"list_recent_notes","kind":"decision"}))
        .await;
    assert_eq!(ids(&r), ["c", "b", "a"]);
}

#[tokio::test]
async fn a_leased_claim_can_be_extended_by_its_owner_and_taken_over_once_it_expires() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    let r = c
        .ask(json!({"op":"claim_task_leased","id":"t1","owner":"ann","expected_version":0,"ttl":3600}))
        .await;
    assert_eq!(r["claimed"], true);
    let t = c.ask(json!({"op":"get_task","id":"t1"})).await;
    let lease = t["task"]["lease_until"].as_i64().unwrap();
    let now = unix_now();
    assert!(
        (now + 3598..=now + 3602).contains(&lease),
        "lease {lease} for now {now}"
    );
    let r = c
        .ask(json!({"op":"reclaim_expired","id":"t1","owner":"bob","version":1,"ttl":60}))
        .await;
    assert_eq!(r["reclaimed"], false);
    let r = c
        .ask(json!({"op":"renew_lease","id":"t1","owner":"bob","version":1,"ttl":60}))
        .await;
    assert_eq!(r["extended"], false);
    let r = c
        .ask(json!({"op":"renew_lease","id":"t1","owner":"ann","version":1,"ttl":7200}))
        .await;
    assert_eq!(r["extended"], true);
}

#[tokio::test]
async fn a_lease_of_zero_seconds_is_expired_at_once_and_can_be_reclaimed() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    c.ask(json!({"op":"claim_task_leased","id":"t1","owner":"ann","expected_version":0,"ttl":0}))
        .await;
    let r = c
        .ask(json!({"op":"renew_lease","id":"t1","owner":"ann","version":1,"ttl":60}))
        .await;
    assert_eq!(r["extended"], false);
    let r = c
        .ask(json!({"op":"reclaim_expired","id":"t1","owner":"bob","version":1,"ttl":60}))
        .await;
    assert_eq!(r["reclaimed"], true);
    let t = c.ask(json!({"op":"get_task","id":"t1"})).await;
    assert_eq!(t["task"]["owner"], "bob");
    assert_eq!(t["task"]["version"], 2);
}

#[tokio::test]
async fn a_negative_ttl_is_an_error() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    let r = c
        .ask(
            json!({"op":"claim_task_leased","id":"t1","owner":"ann","expected_version":0,"ttl":-1}),
        )
        .await;
    assert!(r["error"].as_str().unwrap().contains("ttl"), "{r}");
}

/// The first request is the one docs/USAGE.md shows, and what `0.1.0-alpha.1` sends.
#[tokio::test]
async fn a_claim_that_names_no_length_gets_the_default() {
    let shown = r#"{"op":"claim_task","id":"t1","owner":"oakprow","expected_version":0}"#;
    assert!(include_str!("../../../docs/USAGE.md").contains(shown));
    let mut c = start().await;
    for (id, claim, length) in [
        ("t1", shown, 900),
        (
            "t2",
            r#"{"op":"claim_task","id":"t2","owner":"ann","expected_version":0,"ttl":null}"#,
            900,
        ),
        (
            "t3",
            r#"{"op":"claim_task_leased","id":"t3","owner":"ann","expected_version":0}"#,
            900,
        ),
        (
            "t4",
            r#"{"op":"claim_task","id":"t4","owner":"ann","expected_version":0,"ttl":60}"#,
            60,
        ),
    ] {
        c.ask(json!({"op":"insert_task","id":id,"title":"x"})).await;
        let before = unix_now();
        let r = c.raw(claim).await;
        let after = unix_now();
        assert_eq!(r["claimed"], true, "{claim}: {r}");
        let until = r["lease_until"].as_i64().unwrap();
        assert!(
            (before + length..=after + length).contains(&until),
            "{claim}: {r}"
        );
        let t = c.ask(json!({"op":"get_task","id":id})).await;
        assert_eq!(t["task"]["lease_until"], until);
    }
}

/// The takeover is asked of the store, so that the test can choose the time.
#[tokio::test]
async fn a_claimer_that_goes_away_keeps_the_task_only_until_the_default_ends() {
    let db = database().await;
    db.insert_task("t1", "x", 0).await.unwrap();
    let addr = serve(Arc::clone(&db)).await;
    let mut gone = Client::connect(addr).await;
    let r = gone
        .ask(json!({"op":"claim_task","id":"t1","owner":"ann","expected_version":0}))
        .await;
    let end = r["lease_until"].as_i64().unwrap();
    drop(gone);

    let early = db.reclaim_expired("t1", "bob", 1, end - 1, 60).await;
    assert!(!early.unwrap());
    let in_time = db.reclaim_expired("t1", "bob", 1, end, 60).await;
    assert!(in_time.unwrap());

    let mut back = Client::connect(addr).await;
    let r = back
        .ask(json!({"op":"finish_task","id":"t1","owner":"ann","version":1,"outcome":"done"}))
        .await;
    assert_eq!(r, json!({"finished": false}));
}

#[tokio::test]
async fn a_claim_with_a_bad_length_is_an_error_and_the_task_stays_open() {
    let mut c = start().await;
    let get = json!({"op":"get_task","id":"t1"});
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    let open = c.ask(get.clone()).await;
    for op in ["claim_task", "claim_task_leased"] {
        for ttl in [
            json!(-1),
            json!(28_801),
            json!(i64::MAX),
            json!("60"),
            json!(1.5),
        ] {
            let r = c
                .ask(json!({"op":op,"id":"t1","owner":"ann","expected_version":0,"ttl":ttl}))
                .await;
            assert!(r["error"].is_string(), "{op} {ttl}: {r}");
        }
    }
    assert_eq!(c.ask(get).await, open);
}

#[tokio::test]
async fn a_renewal_or_takeover_over_the_limit_is_an_error_and_changes_nothing() {
    let mut c = start().await;
    let get = json!({"op":"get_task","id":"t1"});
    let ask = |op: &str, owner: &str, ttl: i64| json!({"op":op,"id":"t1","owner":owner,"version":1,"ttl":ttl});
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    c.ask(json!({"op":"claim_task","id":"t1","owner":"ann","expected_version":0,"ttl":60}))
        .await;

    let held = c.ask(get.clone()).await;
    let r = c.ask(ask("renew_lease", "ann", 28_801)).await;
    assert!(r["error"].is_string(), "{r}");
    assert_eq!(c.ask(get.clone()).await, held);
    let r = c.ask(ask("renew_lease", "ann", 28_800)).await;
    assert_eq!(r["extended"], true, "{r}");

    let r = c.ask(ask("renew_lease", "ann", 0)).await;
    assert_eq!(r["extended"], true, "{r}");
    let expired = c.ask(get.clone()).await;
    let r = c.ask(ask("reclaim_expired", "bob", 28_801)).await;
    assert!(r["error"].is_string(), "{r}");
    assert_eq!(c.ask(get).await, expired);
    let r = c.ask(ask("reclaim_expired", "bob", 28_800)).await;
    assert_eq!(r["reclaimed"], true, "{r}");
}

/// The claim is made at the store, so that the test can date it in the past.
#[tokio::test]
async fn renewals_may_carry_a_claim_past_8_hours_in_total() {
    let db = database().await;
    db.insert_task("t1", "x", 0).await.unwrap();
    let start = unix_now() - 1_000;
    let claimed = db.claim_task_leased("t1", "ann", 0, start, 28_800).await;
    assert!(claimed.unwrap());

    let mut c = Client::connect(serve(db).await).await;
    for _ in 0..2 {
        let r = c
            .ask(json!({"op":"renew_lease","id":"t1","owner":"ann","version":1,"ttl":28_800}))
            .await;
        assert_eq!(r["extended"], true, "{r}");
        assert!(r["lease_until"].as_i64().unwrap() >= start + 29_800, "{r}");
    }
}

#[tokio::test]
async fn a_claim_of_zero_seconds_locks_nothing() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    let r = c
        .ask(json!({"op":"claim_task","id":"t1","owner":"ann","expected_version":0,"ttl":0}))
        .await;
    assert_eq!(r["claimed"], true);
    let r = c
        .ask(json!({"op":"reclaim_expired","id":"t1","owner":"bob","version":1,"ttl":60}))
        .await;
    assert_eq!(r["reclaimed"], true);
}

#[tokio::test]
async fn a_held_task_is_refused_at_its_current_version_until_it_is_released() {
    let mut c = start().await;
    let get = json!({"op":"get_task","id":"t1"});
    let plain = |v: i64| json!({"op":"claim_task","id":"t1","owner":"bob","expected_version":v});
    let leased = |v: i64| json!({"op":"claim_task_leased","id":"t1","owner":"bob","expected_version":v,"ttl":60});
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    c.ask(json!({"op":"claim_task","id":"t1","owner":"ann","expected_version":0}))
        .await;
    let held = c.ask(get.clone()).await;
    assert_eq!(held["task"]["version"], 1);
    assert_eq!(c.ask(plain(1)).await, json!({"claimed": false}));
    assert_eq!(c.ask(leased(1)).await, json!({"claimed": false}));
    assert_eq!(c.ask(get).await, held);
    c.ask(json!({"op":"release_task","id":"t1","owner":"ann","version":1}))
        .await;
    assert_eq!(c.ask(leased(2)).await["claimed"], true);
}

#[tokio::test]
async fn claim_renew_and_reclaim_replies_say_when_the_lease_ends() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    let get = json!({"op":"get_task","id":"t1"});

    let r = c
        .ask(json!({"op":"claim_task_leased","id":"t1","owner":"ann","expected_version":0,"ttl":3600}))
        .await;
    assert!(r["lease_until"].is_i64(), "{r}");
    let t = c.ask(get.clone()).await;
    assert_eq!(r["lease_until"], t["task"]["lease_until"]);

    let r = c
        .ask(json!({"op":"renew_lease","id":"t1","owner":"ann","version":1,"ttl":0}))
        .await;
    assert!(r["lease_until"].is_i64(), "{r}");
    let t = c.ask(get.clone()).await;
    assert_eq!(r["lease_until"], t["task"]["lease_until"]);

    let r = c
        .ask(json!({"op":"reclaim_expired","id":"t1","owner":"bob","version":1,"ttl":60}))
        .await;
    assert!(r["lease_until"].is_i64(), "{r}");
    let t = c.ask(get).await;
    assert_eq!(r["lease_until"], t["task"]["lease_until"]);
}

#[tokio::test]
async fn a_refused_lease_request_has_no_lease_until() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    let r = c
        .ask(
            json!({"op":"claim_task_leased","id":"t1","owner":"ann","expected_version":7,"ttl":60}),
        )
        .await;
    assert_eq!(r, json!({"claimed": false}));
    let r = c
        .ask(json!({"op":"renew_lease","id":"t1","owner":"ann","version":0,"ttl":60}))
        .await;
    assert_eq!(r, json!({"extended": false}));
    let r = c
        .ask(json!({"op":"reclaim_expired","id":"t1","owner":"bob","version":0,"ttl":60}))
        .await;
    assert_eq!(r, json!({"reclaimed": false}));
}

/// A `0.1.0-alpha.1` client sends neither request with a version.
#[tokio::test]
async fn renew_and_reclaim_need_the_claims_own_version() {
    let mut c = start().await;
    let get = json!({"op":"get_task","id":"t1"});
    let renew = |v: i64| json!({"op":"renew_lease","id":"t1","owner":"ann","version":v,"ttl":0});
    let reclaim =
        |v: i64| json!({"op":"reclaim_expired","id":"t1","owner":"ann","version":v,"ttl":60});
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    c.ask(json!({"op":"claim_task_leased","id":"t1","owner":"ann","expected_version":0,"ttl":60}))
        .await;
    let held = c.ask(get.clone()).await;
    assert_eq!(c.ask(renew(0)).await, json!({"extended": false}));
    for op in ["renew_lease", "reclaim_expired"] {
        let r = c
            .ask(json!({"op":op,"id":"t1","owner":"ann","ttl":60}))
            .await;
        assert!(r["error"].as_str().unwrap().contains("version"), "{r}");
    }
    assert_eq!(c.ask(get.clone()).await, held);

    assert_eq!(c.ask(renew(1)).await["extended"], true);
    assert_eq!(c.ask(reclaim(0)).await, json!({"reclaimed": false}));
    assert_eq!(c.ask(reclaim(1)).await["reclaimed"], true);
    assert_eq!(c.ask(renew(1)).await, json!({"extended": false}));
    assert_eq!(c.ask(get).await["task"]["version"], 2);
}

#[tokio::test]
async fn tasks_can_be_added_and_claimed_once() {
    let mut c = start().await;
    assert_eq!(
        c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
            .await["ok"],
        true
    );
    let first = c
        .ask(json!({"op":"claim_task","id":"t1","owner":"w1","expected_version":0}))
        .await;
    let second = c
        .ask(json!({"op":"claim_task","id":"t1","owner":"w2","expected_version":0}))
        .await;
    assert_eq!(
        (first["claimed"].clone(), second["claimed"].clone()),
        (json!(true), json!(false))
    );
    let t = c.ask(json!({"op":"get_task","id":"t1"})).await;
    assert_eq!(
        (t["task"]["owner"].clone(), t["task"]["version"].clone()),
        (json!("w1"), json!(1))
    );
}

#[tokio::test]
async fn bad_input_gets_an_error_and_the_connection_stays_usable() {
    let mut c = start().await;
    assert!(c.raw("").await["error"].is_string());
    assert!(c.raw("[1]").await["error"].is_string());
    assert!(c.ask(json!({"op":"nope"})).await["error"].is_string());
    assert!(c.ask(json!({"op":"get_note"})).await["error"].is_string());
    assert!(c.ask(json!({"op":"get_note","id":1})).await["error"].is_string());
    assert_eq!(c.ask(json!({"op":"count_notes"})).await["count"], 0);
}

/// Sends `parts` as separate writes and returns all the server sends before it
/// closes the connection. Fails on a reset, though loopback may not show one if
/// the server stops reading early.
async fn send_until_closed(addr: std::net::SocketAddr, parts: &[&str]) -> String {
    let (mut read, mut write) = TcpStream::connect(addr).await.unwrap().into_split();
    let parts: Vec<String> = parts.iter().map(|p| p.to_string()).collect();
    tokio::spawn(async move {
        for part in parts {
            if write.write_all(part.as_bytes()).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        std::future::pending::<()>().await;
    });
    let mut replies = String::new();
    timeout(Duration::from_secs(10), read.read_to_string(&mut replies))
        .await
        .expect("the server must close the connection")
        .expect("the reply must arrive before the close");
    replies
}

/// Invalid UTF-8 is not JSON, so it gets one error and the connection closes, like any
/// other non-JSON line (ADR 0053). It must not be turned into replacement characters and
/// stored as if it were a valid request.
#[tokio::test]
async fn a_request_line_that_is_not_utf8_is_refused_and_closes_the_connection() {
    let db = database().await;
    let addr = serve(Arc::clone(&db)).await;
    let mut c = Client::connect(addr).await;
    // Sent as one write, so the line after the bad one is already at the server.
    let bad = b"{\"op\":\"insert_note\",\"id\":\"n1\",\"ts\":1,\"author\":\"a\",\"kind\":\"k\",\"body\":\"\xff\"}\n\
        {\"op\":\"insert_task\",\"id\":\"t1\",\"title\":\"x\"}\n";
    c.writer.write_all(bad).await.unwrap();
    let mut reply = String::new();
    let read = timeout(Duration::from_secs(5), c.reader.read_line(&mut reply))
        .await
        .expect("the server must answer an invalid UTF-8 line")
        .expect("the reply must be readable");
    assert!(read > 0, "the server closed without an error reply");
    let value: Value = serde_json::from_str(&reply).unwrap();
    assert!(
        value["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("bad request: ") && e.contains("UTF-8")),
        "{value}"
    );
    let mut rest = String::new();
    let closed = timeout(Duration::from_secs(5), c.reader.read_line(&mut rest))
        .await
        .expect("the server must close after a line that is not JSON")
        .expect("the close must be clean");
    assert_eq!(closed, 0, "the connection stayed open: {rest:?}");
    assert!(db.get_note("n1").await.unwrap().is_none());
    assert!(db.get_task("t1").await.unwrap().is_none());
}

#[tokio::test]
async fn an_http_request_gets_one_error_and_nothing_in_its_body_is_run() {
    let mut c = start().await;
    let addr = c.writer.peer_addr().unwrap();
    let head = "POST / HTTP/1.1\r\n";
    let headers = "Host: x\r\nContent-Type: text/plain\r\n\r\n";
    let body = "{\"op\":\"insert_task\",\"id\":\"t\",\"title\":\"x\"}\n";
    let whole = format!("{head}{headers}{body}");
    let large = format!("{head}{headers}{}", body.repeat(100_000));
    for parts in [&[whole.as_str()][..], &[head, headers, body], &[&large]] {
        let replies = send_until_closed(addr, parts).await;
        assert_eq!(replies.lines().count(), 1, "{replies}");
        assert!(replies.contains("bad request"), "{replies}");
    }
    let long_target = format!("POST /{} HTTP/1.1\r\n", "a".repeat(LINE_LIMIT));
    let replies = send_until_closed(addr, &[&long_target, headers, body]).await;
    assert_eq!(replies.lines().count(), 2, "{replies}");
    assert_eq!(
        c.ask(json!({"op":"get_task","id":"t"})).await["task"],
        Value::Null
    );
}

#[tokio::test]
async fn keyword_search_is_literal_and_pattern_search_uses_wildcards() {
    let mut c = start().await;
    for (id, body) in [("n1", "50% off"), ("n2", "50 items"), ("n3", "deploy api")] {
        c.ask(json!({"op":"insert_note","id":id,"ts":1,"author":"a","kind":"k","body":body}))
            .await;
    }
    let literal = c.ask(json!({"op":"search_notes","keyword":"50%"})).await;
    assert_eq!(literal["notes"].as_array().unwrap().len(), 1);
    let pattern = c
        .ask(json!({"op":"search_notes_pattern","pattern":"50%"}))
        .await;
    assert_eq!(pattern["notes"].as_array().unwrap().len(), 2);
    let none = c
        .ask(json!({"op":"search_notes_pattern","pattern":"deploy"}))
        .await;
    assert_eq!(none["notes"].as_array().unwrap().len(), 0);
    assert!(c.ask(json!({"op":"search_notes_pattern"})).await["error"].is_string());
}

const LINE_LIMIT: usize = 1 << 20;

fn count_request_of_length(len: usize) -> String {
    let base = r#"{"op":"count_notes"}"#;
    format!("{base}{}", " ".repeat(len - base.len()))
}

#[tokio::test]
async fn a_line_at_the_limit_is_served_and_one_over_is_refused() {
    let mut c = start().await;
    let at = c.raw(&count_request_of_length(LINE_LIMIT)).await;
    assert_eq!(at["count"], 0);
    let under = c.raw(&count_request_of_length(LINE_LIMIT - 1)).await;
    assert_eq!(under["count"], 0);
    let over = c.raw(&count_request_of_length(LINE_LIMIT + 1)).await;
    assert!(over["error"].as_str().unwrap().contains("too long"));
    assert_eq!(c.ask(json!({"op":"count_notes"})).await["count"], 0);
}

#[tokio::test]
async fn a_line_at_the_limit_with_crlf_is_served() {
    let mut c = start().await;
    let at = c
        .raw(&format!("{}\r", count_request_of_length(LINE_LIMIT)))
        .await;
    assert_eq!(at["count"], 0);
}

#[tokio::test]
async fn a_request_without_a_newline_before_the_peer_closes_is_served() {
    let addr = serve(database().await).await;
    let stream = TcpStream::connect(addr).await.unwrap();
    let (read, mut write) = stream.into_split();
    write.write_all(br#"{"op":"count_notes"}"#).await.unwrap();
    write.shutdown().await.unwrap();
    let mut reply = String::new();
    BufReader::new(read).read_line(&mut reply).await.unwrap();
    assert_eq!(reply, "{\"count\":0}\n");
}

#[tokio::test]
async fn a_line_over_the_limit_without_a_newline_is_refused_as_too_long() {
    let addr = serve(database().await).await;
    let stream = TcpStream::connect(addr).await.unwrap();
    let (read, mut write) = stream.into_split();
    write.write_all(&vec![b'x'; LINE_LIMIT + 2]).await.unwrap();
    write.shutdown().await.unwrap();
    let mut reply = String::new();
    BufReader::new(read).read_line(&mut reply).await.unwrap();
    let value: Value = serde_json::from_str(&reply).unwrap();
    assert!(
        value["error"].as_str().unwrap().contains("too long"),
        "{value}"
    );
}

#[tokio::test]
async fn a_line_far_over_the_limit_is_refused_once_and_skipped() {
    let mut c = start().await;
    let huge = "x".repeat(3 * LINE_LIMIT);
    let r = c.raw(&huge).await;
    assert!(r["error"].as_str().unwrap().contains("too long"));
    assert_eq!(c.ask(json!({"op":"count_notes"})).await["count"], 0);
}

async fn bind_error(addr: &str) -> crewlog::Error {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    match Server::bind(addr, WriterQueue::new(Arc::new(db))).await {
        Ok(_) => panic!("{addr} must be refused"),
        Err(e) => e,
    }
}

#[tokio::test]
async fn a_wildcard_address_is_refused_as_a_configuration_error() {
    for addr in ["0.0.0.0:0", "[::]:0"] {
        let e = bind_error(addr).await;
        assert!(matches!(e, crewlog::Error::Config(_)), "{addr}: {e:?}");
    }
}

#[tokio::test]
async fn a_non_loopback_address_is_refused_before_any_bind_is_tried() {
    let held = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = held.local_addr().unwrap().port();
    let e = bind_error(&format!("0.0.0.0:{port}")).await;
    assert!(
        matches!(e, crewlog::Error::Config(_)),
        "a bind would have failed with address in use; got {e:?}"
    );
    drop(held);
}

#[tokio::test]
async fn an_address_without_a_port_is_a_configuration_error() {
    let e = bind_error("127.0.0.1").await;
    assert!(matches!(e, crewlog::Error::Config(_)), "{e:?}");
}

#[tokio::test]
async fn loopback_names_and_both_loopback_families_are_accepted() {
    for addr in ["127.0.0.1:0", "[::1]:0", "localhost:0"] {
        let db = connect("turso://:memory:").await.unwrap();
        db.migrate().await.unwrap();
        let server = Server::bind(addr, WriterQueue::new(Arc::new(db)))
            .await
            .unwrap_or_else(|e| panic!("{addr}: {e:?}"));
        assert!(server.local_addr().ip().is_loopback(), "{addr}");
    }
}

#[tokio::test]
async fn a_negative_ttl_is_an_error_for_renew_and_reclaim_and_changes_nothing() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    c.ask(json!({"op":"claim_task_leased","id":"t1","owner":"ann","expected_version":0,"ttl":0}))
        .await;
    for req in [
        json!({"op":"renew_lease","id":"t1","owner":"ann","version":1,"ttl":-1}),
        json!({"op":"reclaim_expired","id":"t1","owner":"bob","version":1,"ttl":-1}),
    ] {
        let r = c.ask(req).await;
        assert!(r["error"].as_str().unwrap().contains("ttl"), "{r}");
    }
    let t = c.ask(json!({"op":"get_task","id":"t1"})).await;
    assert_eq!(
        (t["task"]["owner"].clone(), t["task"]["version"].clone()),
        (json!("ann"), json!(1))
    );
}

#[tokio::test]
async fn tasks_are_listed_finished_and_released() {
    let mut c = start().await;
    for id in ["b", "a"] {
        c.ask(json!({"op":"insert_task","id":id,"title":"t"})).await;
    }
    let r = c.ask(json!({"op":"list_tasks"})).await;
    let ids: Vec<&str> = r["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["a", "b"]);

    let claim = |id: &str, v: i64| json!({"op":"claim_task_leased","id":id,"owner":"ann","expected_version":v,"ttl":60});
    assert_eq!(c.ask(claim("a", 0)).await["claimed"], true);
    assert_eq!(c.ask(claim("b", 0)).await["claimed"], true);

    let r = c
        .ask(json!({"op":"finish_task","id":"a","owner":"ann","version":1,"outcome":"done"}))
        .await;
    assert_eq!(r["finished"], true);
    let r = c
        .ask(json!({"op":"finish_task","id":"a","owner":"ann","version":1,"outcome":"done"}))
        .await;
    assert_eq!(r["finished"], false);
    let r = c
        .ask(json!({"op":"finish_task","id":"b","owner":"ann","version":1,"outcome":"bogus"}))
        .await;
    assert!(r["error"].as_str().unwrap().contains("done"));

    let r = c
        .ask(json!({"op":"release_task","id":"b","owner":"ann","version":1}))
        .await;
    assert_eq!(r["released"], true);
    let r = c.ask(json!({"op":"list_tasks","state":"open"})).await;
    assert_eq!(r["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(r["tasks"][0]["version"], 2);
    let r = c.ask(json!({"op":"list_tasks","state":"done"})).await;
    assert_eq!(r["tasks"][0]["id"], "a");
}

#[tokio::test]
async fn a_released_task_carries_the_servers_time() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    c.ask(json!({"op":"claim_task","id":"t1","owner":"ann","expected_version":0}))
        .await;
    let before = unix_now();
    assert_eq!(
        c.ask(json!({"op":"release_task","id":"t1","owner":"ann","version":1}))
            .await,
        json!({"released": true})
    );
    let after = unix_now();
    let task = c.ask(json!({"op":"get_task","id":"t1"})).await["task"].take();
    let changed = task["updated_at"].as_i64().unwrap();
    assert!((before..=after).contains(&changed), "{task}");
}

#[tokio::test]
async fn a_fenced_note_is_written_only_under_a_live_claim() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t","title":"x"}))
        .await;
    let note = |id: &str, owner: &str, v: i64| {
        json!({"op":"insert_note_fenced","id":id,"ts":1,"author":owner,"kind":"observation",
            "body":"b","task":"t","owner":owner,"version":v})
    };
    assert_eq!(c.ask(note("n0", "ann", 0)).await["written"], false);
    c.ask(json!({"op":"claim_task_leased","id":"t","owner":"ann","expected_version":0,"ttl":60}))
        .await;
    assert_eq!(c.ask(note("n1", "ann", 1)).await["written"], true);
    assert_eq!(c.ask(note("n2", "bob", 1)).await["written"], false);
    assert_eq!(c.ask(json!({"op":"count_notes"})).await["count"], 1);
    c.ask(json!({"op":"release_task","id":"t","owner":"ann","version":1}))
        .await;
    assert_eq!(c.ask(note("n3", "ann", 1)).await["written"], false);
    assert_eq!(c.ask(json!({"op":"count_notes"})).await["count"], 1);
}

/// What `0.1.0-alpha.1`'s client reads; it ignores the fields it does not know.
mod older {
    #[derive(serde::Deserialize)]
    pub struct Note {
        pub id: String,
        pub ts: i64,
        pub author: String,
        pub kind: String,
        pub body: String,
    }

    #[derive(serde::Deserialize)]
    pub struct Task {
        pub id: String,
        pub title: String,
        pub state: String,
        pub owner: Option<String>,
        pub version: i64,
        pub lease_until: Option<i64>,
    }
}

/// `received_at` and `task` in the request are not the sender's to say.
#[tokio::test]
async fn a_note_reply_says_when_the_server_got_it_and_which_task_it_is_about() {
    let mut c = start().await;
    let before = unix_now();
    c.ask(json!({"op":"insert_note","id":"n1","ts":5,"author":"a","kind":"k","body":"x","received_at":1,"task":"t9"}))
        .await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    c.ask(json!({"op":"claim_task","id":"t1","owner":"ann","expected_version":0}))
        .await;
    let r = c
        .ask(json!({"op":"insert_note_fenced","id":"n2","ts":6,"author":"ann","kind":"k","body":"x","task":"t1","owner":"ann","version":1}))
        .await;
    assert_eq!(r, json!({"written": true}));
    let after = unix_now();

    let found = c.ask(json!({"op":"search_notes","keyword":"x"})).await;
    for (i, id, ts, task) in [(0_usize, "n1", 5, Value::Null), (1, "n2", 6, json!("t1"))] {
        let n = c.ask(json!({"op":"get_note","id":id})).await["note"].take();
        assert_eq!(found["notes"][i], n);
        assert_eq!((&n["ts"], &n["task"]), (&json!(ts), &task), "{n}");
        let received = n["received_at"].as_i64().unwrap();
        assert!((before..=after).contains(&received), "{n}");
        let old: older::Note = serde_json::from_value(n).unwrap();
        assert_eq!((old.id.as_str(), old.ts, old.body.as_str()), (id, ts, "x"));
        assert_eq!(old.kind, "k");
        assert!(!old.author.is_empty());
    }
}

/// The requests are the ones docs/USAGE.md shows.
#[tokio::test]
async fn a_note_can_be_put_on_a_task_without_a_claim_and_is_listed_with_the_others() {
    let shown = r#"{"op":"insert_note_on_task","id":"n3","ts":1766275200,"author":"server/lead","kind":"decision","body":"Leave the old table alone.","task":"t1"}"#;
    let list = r#"{"op":"list_notes","task":"t1"}"#;
    for request in [shown, list] {
        assert!(include_str!("../../../docs/USAGE.md").contains(request));
    }
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    assert_eq!(c.raw(list).await, json!({"notes": []}));
    c.ask(json!({"op":"claim_task","id":"t1","owner":"ann","expected_version":0}))
        .await;
    let before = unix_now();
    c.ask(json!({"op":"insert_note_fenced","id":"n2","ts":1766275300,"author":"ann","kind":"k","body":"x","task":"t1","owner":"ann","version":1}))
        .await;
    c.ask(json!({"op":"insert_note","id":"n1","ts":1,"author":"ann","kind":"k","body":"t1"}))
        .await;
    for _ in 0..2 {
        assert_eq!(c.raw(shown).await, json!({"ok": true}));
    }
    let after = unix_now();

    let listed = c.raw(list).await["notes"].take();
    assert_eq!(listed.as_array().unwrap().len(), 2, "{listed}");
    for (i, id) in [(0_usize, "n3"), (1, "n2")] {
        let n = c.ask(json!({"op":"get_note","id":id})).await["note"].take();
        assert_eq!(listed[i], n);
        assert_eq!(n["task"], "t1");
        let received = n["received_at"].as_i64().unwrap();
        assert!((before..=after).contains(&received), "{n}");
    }
    assert_eq!(listed[0]["author"], "server/lead");
    assert_eq!(listed[0]["kind"], "decision");
    assert_eq!(listed[0]["body"], "Leave the old table alone.");
    assert_eq!(listed[0]["ts"], 1_766_275_200);
}

#[tokio::test]
async fn a_note_on_a_task_that_does_not_exist_is_refused_with_the_code_no_such_task() {
    let mut c = start().await;
    let r = c
        .ask(json!({"op":"insert_note_on_task","id":"n1","ts":1,"author":"a","kind":"k","body":"b","task":"t9"}))
        .await;
    assert_eq!(
        r,
        json!({"error": "there is no task t9", "code": "no_such_task"})
    );
    assert_eq!(c.ask(json!({"op":"count_notes"})).await["count"], 0);
    let r = c.ask(json!({"op":"list_notes","task":"t9"})).await;
    assert_eq!(r, json!({"notes": []}));
}

/// The id is only looked for, so it can be as long as a request.
#[tokio::test]
async fn the_refusal_no_such_task_names_the_id_and_stays_short() {
    let mut c = start().await;
    let long = |text: &str, n: usize| text.repeat(n);
    for (task, shown) in [
        ("t9".to_owned(), "t9".to_owned()),
        ("pc/\u{eb}-1".into(), "pc/\u{eb}-1".into()),
        (String::new(), r#""""#.into()),
        ("t9 ".into(), r#""t9 ""#.into()),
        ("t9\n".into(), r#""t9\n""#.into()),
        ("t\"9".into(), r#""t\"9""#.into()),
        ("t9\u{202e}".into(), r#""t9\u{202e}""#.into()),
        (long("x", 100), long("x", 100)),
        (long("x", 101), long("x", 100) + "... (101 bytes)"),
        (long("\u{eb}", 101), long("\u{eb}", 100) + "... (202 bytes)"),
        (long("x", 1_000_000), long("x", 100) + "... (1000000 bytes)"),
        (
            long(" ", 1_000_000),
            format!("\"{}\"... (1000000 bytes)", long(" ", 100)),
        ),
    ] {
        let r = c
            .ask(json!({"op":"insert_note_on_task","id":"n1","ts":1,"author":"a","kind":"k","body":"b","task":task}))
            .await;
        let error = format!("there is no task {shown}");
        assert_eq!(r, json!({"error": error, "code": "no_such_task"}));
    }
}

/// `owner` and `version` too: a sender that wants the check on its claim must not be
/// told `ok` by the request that makes none (ADR 0076).
#[tokio::test]
async fn the_requests_for_a_tasks_notes_refuse_fields_they_do_not_know() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    let note = json!({"op":"insert_note_on_task","id":"n1","ts":1,"author":"a","kind":"k","body":"b","task":"t1"});
    let list = json!({"op":"list_notes","task":"t1"});
    for (request, unknown, needed) in [
        (
            note,
            &["owner", "version", "received_at", "tasks"][..],
            &["id", "ts", "author", "kind", "body", "task"][..],
        ),
        (list, &["state", "id", "limit"], &["task"]),
    ] {
        for field in unknown {
            let mut more = request.clone();
            more[field] = 1.into();
            let r = c.ask(more).await;
            let text = r["error"].as_str().unwrap();
            assert!(text.contains(&format!("unknown field `{field}`")), "{r}");
            assert_eq!(r.get("code"), None, "{r}");
        }
        for field in needed {
            let mut less = request.clone();
            less.as_object_mut().unwrap().remove(*field);
            let r = c.ask(less).await;
            let text = r["error"].as_str().unwrap();
            assert!(text.contains(&format!("missing field `{field}`")), "{r}");
        }
    }
    assert_eq!(c.ask(json!({"op":"count_notes"})).await["count"], 0);
}

/// The task is made and claimed at the store, so that both are long past when the
/// server renews and finishes it.
#[tokio::test]
async fn a_task_reply_says_when_it_last_changed_and_a_renewal_is_no_change() {
    let db = database().await;
    let past = unix_now() - 1_000;
    db.insert_task("t1", "x", past).await.unwrap();
    let claimed = db.claim_task_leased("t1", "ann", 0, past + 1, 28_800).await;
    assert!(claimed.unwrap());
    let mut c = Client::connect(serve(db).await).await;
    let get = json!({"op":"get_task","id":"t1"});

    let r = c
        .ask(json!({"op":"renew_lease","id":"t1","owner":"ann","version":1,"ttl":60}))
        .await;
    assert_eq!(r["extended"], true);
    let t = c.ask(get.clone()).await["task"].take();
    assert_eq!(t["lease_until"], r["lease_until"]);
    assert_eq!(t["created_at"], past);
    assert_eq!(t["updated_at"], past + 1);

    let before = unix_now();
    c.ask(json!({"op":"finish_task","id":"t1","owner":"ann","version":1,"outcome":"done"}))
        .await;
    let after = unix_now();
    let t = c.ask(get).await["task"].take();
    assert_eq!(t["created_at"], past);
    let changed = t["updated_at"].as_i64().unwrap();
    assert!((before..=after).contains(&changed), "{t}");
}

#[tokio::test]
async fn a_new_task_carries_the_servers_time_and_older_clients_can_read_it() {
    let mut c = start().await;
    let before = unix_now();
    c.ask(json!({"op":"insert_task","id":"t1","title":"x","created_at":1,"now":1}))
        .await;
    let after = unix_now();
    let mut t = c.ask(json!({"op":"get_task","id":"t1"})).await["task"].take();
    let made = t["created_at"].as_i64().unwrap();
    assert!((before..=after).contains(&made), "{t}");
    assert_eq!(
        t,
        json!({"id":"t1","title":"x","state":"open","owner":null,"version":0,"lease_until":null,
            "repo":null,"assignee":null,"created_by":null,
            "created_at":made,"updated_at":made,"blocked_by":[],"brief":null})
    );

    t.as_object_mut().unwrap().remove("brief");
    let listed = c.ask(json!({"op":"list_tasks"})).await;
    assert_eq!(listed, json!({"tasks": [t]}), "a list leaves briefs out");

    let old: older::Task = serde_json::from_value(t).unwrap();
    assert_eq!(
        (old.id.as_str(), old.title.as_str(), old.state.as_str()),
        ("t1", "x", "open")
    );
    assert_eq!((old.owner, old.version, old.lease_until), (None, 0, None));
}

/// The request is the one docs/USAGE.md shows.
#[tokio::test]
async fn a_created_task_keeps_every_field_and_only_get_task_shows_its_brief() {
    let shown = r#"{"op":"create_task","id":"t2","title":"fix the login test","created_by":"server/lead","brief":"Run it 50 times and find why it fails.","repo":"web","assignee":"pc"}"#;
    assert!(include_str!("../../../docs/USAGE.md").contains(shown));
    let mut c = start().await;
    let before = unix_now();
    assert_eq!(c.raw(shown).await, json!({"created": true}));
    let after = unix_now();
    let mut t = c.ask(json!({"op":"get_task","id":"t2"})).await["task"].take();
    let made = t["created_at"].as_i64().unwrap();
    assert!((before..=after).contains(&made), "{t}");
    assert_eq!(
        t,
        json!({"id":"t2","title":"fix the login test","state":"open","owner":null,"version":0,
            "lease_until":null,"repo":"web","assignee":"pc","created_by":"server/lead",
            "created_at":made,"updated_at":made,"blocked_by":[],
            "brief":"Run it 50 times and find why it fails."})
    );

    t.as_object_mut().unwrap().remove("brief");
    for list in [
        json!({"op":"list_tasks"}),
        json!({"op":"list_tasks","state":"open"}),
    ] {
        let listed = c.ask(list).await;
        assert_eq!(listed, json!({"tasks": [t]}), "a list leaves briefs out");
    }
}

#[tokio::test]
async fn a_task_can_be_created_without_the_optional_fields() {
    let mut c = start().await;
    let left_out = json!({"op":"create_task","id":"t1","title":"x","created_by":"lead"});
    let null = json!({"op":"create_task","id":"t1","title":"x","created_by":"lead",
        "brief":null,"repo":null,"assignee":null,"blocked_by":null});
    assert_eq!(c.ask(left_out).await, json!({"created": true}));
    assert_eq!(c.ask(null).await, json!({"created": false}), "the same");
    let older = json!({"op":"create_task","id":"t1","title":"x","created_by":"lead",
        "brief":null,"repo":null,"assignee":null});
    assert_eq!(c.ask(older).await, json!({"created": false}), "the same");
    let t = c.ask(json!({"op":"get_task","id":"t1"})).await["task"].take();
    for field in ["brief", "repo", "assignee"] {
        assert_eq!(t[field], Value::Null, "{t}");
    }
    assert_eq!(t["blocked_by"], json!([]), "{t}");

    for field in ["id", "title", "created_by"] {
        let mut request = json!({"op":"create_task","id":"t2","title":"x","created_by":"lead"});
        request.as_object_mut().unwrap().remove(field);
        let text = c.ask(request).await["error"].take();
        let missing = format!("missing field `{field}`");
        assert!(text.as_str().unwrap().contains(&missing), "{text}");
    }
    let t = c.ask(json!({"op":"get_task","id":"t2"})).await;
    assert_eq!(t, json!({"task": null}));
}

/// The task is made and claimed at the store, long before the server is asked, so
/// that a repeat which wrote anything would show in the times.
#[tokio::test]
async fn creating_a_task_again_changes_nothing_and_a_different_one_is_refused() {
    let db = database().await;
    let past = unix_now() - 1_000;
    let mut task = NewTask::new("t1", "x", "lead");
    task.brief = Some("do this".into());
    assert!(db.create_task(&task, past).await.unwrap().created);
    let claimed = db.claim_task_leased("t1", "ann", 0, past + 1, 28_800).await;
    assert!(claimed.unwrap());
    let mut c = Client::connect(serve(db).await).await;
    let get = json!({"op":"get_task","id":"t1"});
    let held = c.ask(get.clone()).await;
    assert_eq!(held["task"]["updated_at"], past + 1);

    let same =
        json!({"op":"create_task","id":"t1","title":"x","created_by":"lead","brief":"do this"});
    assert_eq!(c.ask(same.clone()).await, json!({"created": false}));
    assert_eq!(c.ask(get.clone()).await, held);

    for (field, value) in [
        ("title", "y"),
        ("created_by", "someone"),
        ("brief", "do that"),
        ("repo", "web"),
    ] {
        let mut other = same.clone();
        other[field] = value.into();
        let r = c.ask(other).await;
        assert_eq!(r["code"], "already_exists", "{field}: {r}");
        let named = format!("`{field}`");
        assert!(r["error"].as_str().unwrap().contains(&named), "{r}");
        assert_eq!(c.ask(get.clone()).await, held, "{field}");
    }
}

/// A server that drops a field it does not know would answer that it made the task,
/// and the caller would not learn that the field is missing (ADR 0076).
#[tokio::test]
async fn create_task_refuses_a_field_it_does_not_know_and_insert_task_ignores_it() {
    let mut c = start().await;
    for (n, field) in ["breif", "blockers", "created_at", "now", "Brief"]
        .into_iter()
        .enumerate()
    {
        let (strict, tolerant) = (format!("new{n}"), format!("old{n}"));
        let mut create = json!({"op":"create_task","id":strict,"title":"x","created_by":"lead"});
        create[field] = 1.into();
        let r = c.ask(create).await;
        let text = r["error"].as_str().unwrap();
        assert!(text.contains(&format!("unknown field `{field}`")), "{r}");
        assert_eq!(r.get("code"), None, "{r}");
        let t = c.ask(json!({"op":"get_task","id":strict})).await;
        assert_eq!(t, json!({"task": null}), "{field}");

        let mut insert = json!({"op":"insert_task","id":tolerant,"title":"x"});
        insert[field] = 1.into();
        assert_eq!(c.ask(insert).await, json!({"ok": true}), "{field}");
    }
    let insert = json!({"op":"insert_task","id":"linked","title":"x","blocked_by":1});
    assert_eq!(c.ask(insert).await, json!({"ok": true}));
}

/// Written with six bytes for each byte of the text, the longest brief is still well
/// under the longest request line.
#[tokio::test]
async fn the_longest_brief_can_be_sent_and_read_and_one_byte_more_is_refused() {
    let mut c = start().await;
    let create = |id: &str, brief: &str| json!({"op":"create_task","id":id,"title":"x","created_by":"lead","brief":brief});
    let longest = "\u{1}".repeat(32_768);
    let request = create("t1", &longest);
    assert!(request.to_string().len() > 6 * 32_768);
    assert_eq!(c.ask(request).await, json!({"created": true}));
    let t = c.ask(json!({"op":"get_task","id":"t1"})).await;
    assert!(
        t["task"]["brief"] == longest.as_str(),
        "it came back changed"
    );

    for (id, brief) in [("t2", format!("{longest}a")), ("t3", String::new())] {
        let r = c.ask(create(id, &brief)).await;
        assert_eq!(r["code"], "invalid", "{r}");
        let t = c.ask(json!({"op":"get_task","id":id})).await;
        assert_eq!(t, json!({"task": null}));
    }
}

const ZERO: &str = "a\u{0}b";

/// Every operation that writes, with the fields that are only used to find a row.
fn writing_requests() -> Vec<(Value, &'static [&'static str])> {
    vec![
        (
            json!({"op":"insert_note","id":"n1","ts":1,"author":"ann","kind":"k","body":"b"}),
            &[],
        ),
        (
            json!({"op":"insert_note_fenced","id":"n2","ts":1,"author":"ann","kind":"k","body":"b",
                "task":"held","owner":"ann","version":1}),
            &["task", "owner"],
        ),
        (
            json!({"op":"insert_note_on_task","id":"n3","ts":1,"author":"ann","kind":"k","body":"b",
                "task":"held"}),
            &[],
        ),
        (json!({"op":"insert_task","id":"new","title":"x"}), &[]),
        (
            json!({"op":"create_task","id":"new","title":"x","created_by":"lead","brief":"b",
                "repo":"web","assignee":"pc"}),
            &[],
        ),
        (
            json!({"op":"create_task","id":"new","title":"x","created_by":"lead","brief":"b",
                "repo":"web","assignee":"pc","blocked_by":["held"]}),
            &[],
        ),
        (
            json!({"op":"claim_task","id":"open","owner":"ann","expected_version":0}),
            &["id"],
        ),
        (
            json!({"op":"claim_task_leased","id":"open","owner":"ann","expected_version":0,"ttl":60}),
            &["id"],
        ),
        (
            json!({"op":"reclaim_expired","id":"lapsed","owner":"bob","version":1,"ttl":60}),
            &["id"],
        ),
        (
            json!({"op":"renew_lease","id":"held","owner":"ann","version":1,"ttl":60}),
            &["id", "owner"],
        ),
        (
            json!({"op":"finish_task","id":"held","owner":"ann","version":1,"outcome":"done"}),
            &["id", "owner", "outcome"],
        ),
        (
            json!({"op":"release_task","id":"held","owner":"ann","version":1}),
            &["id", "owner"],
        ),
        (
            json!({"op":"assign_task","id":"open","assignee":"pc","expected_version":0}),
            &["id"],
        ),
        (
            json!({"op":"remove_blocker","id":"open","blocker":"held"}),
            &["id", "blocker"],
        ),
        (
            json!({"op":"cancel_task","id":"open","expected_version":0}),
            &["id"],
        ),
        (
            json!({"op":"reopen_task","id":"open","expected_version":0}),
            &["id"],
        ),
        (json!({"op":"set_repo_limit","repo":"web","limit":1}), &[]),
    ]
}

/// One open task, one held for an hour and one whose claim has lapsed.
async fn board() -> Client {
    let mut c = start().await;
    for id in ["open", "held", "lapsed"] {
        c.ask(json!({"op":"insert_task","id":id,"title":"x"})).await;
    }
    for (id, ttl) in [("held", 3600), ("lapsed", 0)] {
        let r = c
            .ask(json!({"op":"claim_task","id":id,"owner":"ann","expected_version":0,"ttl":ttl}))
            .await;
        assert_eq!(r["claimed"], true);
    }
    c
}

async fn contents(c: &mut Client) -> (Value, Value, Value) {
    (
        c.ask(json!({"op":"count_notes"})).await,
        c.ask(json!({"op":"list_tasks"})).await,
        c.ask(json!({"op":"list_repos"})).await,
    )
}

/// Each text field of each request, and the first text of each list, is given U+0000 in
/// turn, so a field added to one of these requests is covered without naming it.
#[tokio::test]
async fn a_zero_byte_in_any_stored_field_is_refused_with_the_code_invalid() {
    for (request, lookups) in writing_requests() {
        for (field, value) in request.as_object().unwrap() {
            let text = match value {
                Value::String(_) => format!("/{field}"),
                Value::Array(_) => format!("/{field}/0"),
                _ => continue,
            };
            if field == "op" || lookups.contains(&field.as_str()) {
                continue;
            }
            let mut c = board().await;
            let before = contents(&mut c).await;
            let mut bad = request.clone();
            *bad.pointer_mut(&text).unwrap() = ZERO.into();
            let r = c.ask(bad.clone()).await;
            assert_eq!(r["code"], "invalid", "{bad}: {r}");
            assert!(r["error"].as_str().unwrap().contains(field), "{bad}: {r}");
            assert_eq!(contents(&mut c).await, before, "{bad}");
        }
    }
}

#[tokio::test]
async fn a_refusal_keeps_the_connection_and_other_errors_have_no_code() {
    let mut c = board().await;
    let long = "i".repeat(1025);
    let r = c
        .ask(json!({"op":"insert_task","id":long,"title":"x"}))
        .await;
    assert_eq!(r["code"], "invalid", "{r}");
    for request in [
        json!({"op":"insert_task","id":"open","title":"again"}),
        json!({"op":"claim_task","id":"open","owner":"ann","expected_version":0,"ttl":-1}),
        json!({"op":"no_such_op"}),
    ] {
        let r = c.ask(request).await;
        assert!(r["error"].is_string(), "{r}");
        assert_eq!(r.get("code"), None, "{r}");
    }
    assert_eq!(c.ask(json!({"op":"count_notes"})).await["count"], 0);
}

const BRIEF_NOT_SHOWN: &str = "has a brief that this client cannot show; upgrade harbormaster-mcp";

/// Tasks with a brief: one open, one held for an hour, one whose claim has lapsed and
/// one that is done.
async fn board_with_briefs() -> Client {
    let mut c = start().await;
    for id in ["open", "held", "lapsed", "done"] {
        let made = c
            .ask(json!({"op":"create_task","id":id,"title":"x","created_by":"lead","brief":"do this"}))
            .await;
        assert_eq!(made, json!({"created": true}));
    }
    for (id, ttl) in [("held", 3600), ("lapsed", 0), ("done", 3600)] {
        let r = c
            .ask(
                json!({"op":"claim_task","id":id,"owner":"ann","expected_version":0,"ttl":ttl,
                "shows_brief":true}),
            )
            .await;
        assert_eq!(r["claimed"], true, "{r}");
    }
    let r = c
        .ask(json!({"op":"finish_task","id":"done","owner":"ann","version":1,"outcome":"done"}))
        .await;
    assert_eq!(r["finished"], true);
    c
}

/// The first request is the one `0.1.0-alpha.1` sends for a claim without a length, the
/// second is sent by both alphas and the third by `0.2.0-alpha.1` (ADR 0078).
#[tokio::test]
async fn a_task_with_a_brief_is_refused_to_a_client_that_does_not_show_it() {
    let mut c = board_with_briefs().await;
    let before = contents(&mut c).await;
    for id in ["open", "held", "lapsed", "done"] {
        for request in [
            json!({"op":"claim_task","id":id,"owner":"bob","expected_version":0}),
            json!({"op":"claim_task_leased","id":id,"owner":"bob","expected_version":0,"ttl":60}),
            json!({"op":"reclaim_expired","id":id,"owner":"bob","version":1,"ttl":60}),
        ] {
            for shows in [None, Some(Value::Null), Some(false.into())] {
                let mut request = request.clone();
                if let Some(shows) = shows {
                    request["shows_brief"] = shows;
                }
                let refused = json!({"error": format!("{id} {BRIEF_NOT_SHOWN}"),
                    "code": "brief_not_shown"});
                assert_eq!(c.ask(request.clone()).await, refused, "{request}");
            }
        }
    }
    assert_eq!(contents(&mut c).await, before);
}

/// The first request is the one docs/USAGE.md shows.
#[tokio::test]
async fn a_client_that_shows_briefs_gets_a_task_with_one() {
    let shown = r#"{"op":"claim_task_leased","id":"t2","owner":"pc/alice","expected_version":0,"ttl":300,"shows_brief":true}"#;
    assert!(include_str!("../../../docs/USAGE.md").contains(shown));
    let mut c = start().await;
    c.ask(json!({"op":"create_task","id":"t2","title":"x","created_by":"lead","brief":"do this"}))
        .await;
    let before = unix_now();
    let r = c.raw(shown).await;
    let after = unix_now();
    let until = r["lease_until"].as_i64().unwrap();
    assert!((before + 300..=after + 300).contains(&until), "{r}");
    assert_eq!(r, json!({"claimed": true, "lease_until": until}));
    let r = c.raw(shown).await;
    assert_eq!(r, json!({"claimed": false}), "it is held now");

    let mut c = board_with_briefs().await;
    let mut takeover = json!({"op":"reclaim_expired","id":"held","owner":"bob","version":1,"ttl":60,
        "shows_brief":true});
    assert_eq!(c.ask(takeover.clone()).await, json!({"reclaimed": false}));
    takeover["id"] = "lapsed".into();
    assert_eq!(c.ask(takeover).await["reclaimed"], true);
    let t = c.ask(json!({"op":"get_task","id":"lapsed"})).await;
    assert_eq!(
        (&t["task"]["owner"], &t["task"]["brief"]),
        (&json!("bob"), &json!("do this"))
    );
}

#[tokio::test]
async fn a_task_for_someone_else_is_refused_with_the_name_it_is_for() {
    let mut c = start().await;
    for id in ["open", "lapsed"] {
        let create = json!({"op":"create_task","id":id,"title":"x","created_by":"lead",
            "assignee":"pc/alice"});
        assert_eq!(c.ask(create).await, json!({"created": true}));
    }
    let claim = json!({"op":"claim_task","id":"lapsed","owner":"pc/alice","expected_version":0,
        "ttl":0});
    assert_eq!(c.ask(claim).await["claimed"], true);
    let before = contents(&mut c).await;

    let claim = json!({"op":"claim_task","id":"open","expected_version":0});
    let leased = json!({"op":"claim_task_leased","id":"open","expected_version":0,"ttl":60});
    let takeover = json!({"op":"reclaim_expired","id":"lapsed","version":1,"ttl":60});
    for mut request in [claim, leased.clone(), takeover.clone()] {
        request["owner"] = "box/w3".into();
        let id = request["id"].as_str().unwrap();
        let refused = json!({"error": format!("{id} is for pc/alice, not box/w3"),
            "code": "not_for_you"});
        assert_eq!(c.ask(request.clone()).await, refused, "{request}");
    }
    assert_eq!(contents(&mut c).await, before);
    for (mut request, granted) in [(leased, "claimed"), (takeover, "reclaimed")] {
        request["owner"] = "pc/alice".into();
        assert_eq!(c.ask(request).await[granted], true);
    }
}

/// No request gives a claimed task a link, but a board that is restored can have one.
#[tokio::test]
async fn a_task_that_waits_is_refused_with_what_it_waits_for() {
    let db = database().await;
    let mut board = Snapshot::default();
    for (id, state) in [
        ("open", "open"),
        ("lapsed", "claimed"),
        ("b", "open"),
        ("c", "failed"),
    ] {
        let mut task = Task::new(id, "x");
        task.state = state.into();
        if state == "claimed" {
            (task.owner, task.lease_until) = (Some("ann".into()), Some(1));
        }
        board.tasks.push(task);
    }
    for (task, blocker) in [("open", "b"), ("open", "c"), ("lapsed", "c")] {
        board.links.push(Link::new(task, blocker));
    }
    db.restore(&board, 0).await.unwrap();
    let mut c = Client::connect(serve(db).await).await;
    let before = contents(&mut c).await;

    let claim = json!({"op":"claim_task","id":"open","owner":"bob","expected_version":1});
    let says = "open is waiting for b (open), c (failed)";
    let refused = json!({"error": says, "code": "waiting"});
    assert_eq!(c.ask(claim).await, refused);
    let takeover = json!({"op":"reclaim_expired","id":"lapsed","owner":"bob","version":1,"ttl":60});
    let refused = json!({"error": "lapsed is waiting for c (failed)", "code": "waiting"});
    assert_eq!(c.ask(takeover).await, refused);
    assert_eq!(contents(&mut c).await, before);
}

/// The two requests and the refusal are the ones docs/USAGE.md shows.
#[tokio::test]
async fn a_task_waits_until_each_blocker_is_done_or_its_link_is_taken_away() {
    let create = r#"{"op":"create_task","id":"t3","title":"release it","created_by":"server/lead","blocked_by":["t1","t2"]}"#;
    let remove = r#"{"op":"remove_blocker","id":"t3","blocker":"t2"}"#;
    let refused = r#"{"error":"t3 is waiting for t2 (open)","code":"waiting"}"#;
    for shown in [create, remove, refused] {
        assert!(include_str!("../../../docs/USAGE.md").contains(shown));
    }
    let mut c = start().await;
    for id in ["t1", "t2"] {
        c.ask(json!({"op":"insert_task","id":id,"title":"x"})).await;
    }
    assert_eq!(c.raw(create).await, json!({"created": true}));
    let get = json!({"op":"get_task","id":"t3"});
    let mut t = c.ask(get.clone()).await["task"].take();
    let made = t["created_at"].clone();
    let both = json!([{"id":"t1","state":"open"},{"id":"t2","state":"open"}]);
    assert_eq!(
        t,
        json!({"id":"t3","title":"release it","state":"waiting","owner":null,"version":0,
            "lease_until":null,"repo":null,"assignee":null,"created_by":"server/lead",
            "created_at":made,"updated_at":made,"blocked_by":both,"brief":null})
    );

    let claim = |id: &str| json!({"op":"claim_task","id":id,"owner":"ann","expected_version":0});
    assert_eq!(c.ask(claim("t1")).await["claimed"], true);
    let done = json!({"op":"finish_task","id":"t1","owner":"ann","version":1,"outcome":"done"});
    assert_eq!(c.ask(done).await["finished"], true);
    t["blocked_by"][0]["state"] = "done".into();
    assert_eq!(c.ask(get.clone()).await["task"], t);
    let mut listed = t.clone();
    listed.as_object_mut().unwrap().remove("brief");
    let list = c.ask(json!({"op":"list_tasks","state":"waiting"})).await;
    assert_eq!(list, json!({"tasks": [listed]}));
    let refused: Value = serde_json::from_str(refused).unwrap();
    assert_eq!(c.ask(claim("t3")).await, refused);
    assert_eq!(c.raw(create).await, json!({"created": false}));
    assert_eq!(c.ask(get.clone()).await["task"], t);

    assert_eq!(c.raw(remove).await, json!({"removed": true}));
    t["state"] = "open".into();
    t["blocked_by"] = json!([{"id":"t1","state":"done"}]);
    assert_eq!(c.raw(remove).await, json!({"removed": false}));
    assert_eq!(c.raw(create).await, json!({"created": false}));
    assert_eq!(c.ask(get).await["task"], t, "nothing else changed");
    assert_eq!(c.ask(claim("t3")).await["claimed"], true);
}

/// The requests are the lines that the client library of `0.2.0-alpha.2` sends.
#[tokio::test]
async fn an_older_client_sees_no_waiting_task_among_the_open_ones_and_a_claim_says_why() {
    let mut c = start().await;
    for (id, blockers) in [
        ("t1", json!([])),
        ("t2", json!(["t1"])),
        ("t3", json!(["t2", "t1"])),
    ] {
        let create = json!({"op":"create_task","id":id,"title":"x","created_by":"lead",
            "blocked_by":blockers});
        assert_eq!(c.ask(create).await, json!({"created": true}));
    }
    for (request, wanted) in [
        (r#"{"op":"list_tasks","state":"open"}"#, "t1 open"),
        (r#"{"op":"list_tasks"}"#, "t1 open, t2 waiting, t3 waiting"),
    ] {
        let tasks = c.raw(request).await["tasks"].take();
        let tasks: Vec<older::Task> = serde_json::from_value(tasks).unwrap();
        let seen: Vec<_> = tasks
            .iter()
            .map(|t| format!("{} {}", t.id, t.state))
            .collect();
        assert_eq!(seen.join(", "), wanted);
    }
    let claim = r#"{"expected_version":0,"id":"t3","op":"claim_task_leased","owner":"pc/alice","shows_brief":true,"ttl":300}"#;
    let says = "t3 is waiting for t1 (open), t2 (waiting)";
    assert_eq!(
        c.raw(claim).await,
        json!({"error": says, "code": "waiting"})
    );
}

/// The ids and the brief are the longest there are, in characters that JSON writes with six
/// bytes, and still fit in a request line.
#[tokio::test]
async fn a_task_can_wait_for_100_tasks_and_not_for_101() {
    let mut c = start().await;
    let rest = "\u{1}".repeat(1021);
    let ids: Vec<_> = (0..101).map(|i| format!("{i:03}{rest}")).collect();
    for id in &ids {
        let insert = json!({"op":"insert_task","id":id,"title":"x"});
        assert_eq!(c.ask(insert).await, json!({"ok": true}));
    }
    let brief = "\u{1}".repeat(32_768);
    for (n, wanted) in [
        (99, json!({"created": true})),
        (100, json!({"created": true})),
        (
            101,
            json!({"error": "`blocked_by` must have at most 100 ids, not 101", "code": "invalid"}),
        ),
    ] {
        let id = format!("t{n}");
        let create = json!({"op":"create_task","id":id,"title":"x","created_by":"lead",
            "brief":brief,"blocked_by":ids[..n]});
        assert_eq!(c.ask(create).await, wanted, "{n}");
        let t = c.ask(json!({"op":"get_task","id":id})).await["task"].take();
        let blockers = ids[..n]
            .iter()
            .map(|id| json!({"id": id, "state": "open"}))
            .collect();
        let blockers: Option<Vec<_>> = (n <= 100).then_some(blockers);
        assert!(t["blocked_by"] == json!(blockers), "{n}");
    }
}

#[tokio::test]
async fn blockers_that_a_task_cannot_wait_for_are_refused_and_nothing_is_made() {
    let mut c = board().await;
    let before = contents(&mut c).await;
    let create = |blocked_by: Value| json!({"op":"create_task","id":"new","title":"x","created_by":"lead","blocked_by":blocked_by});
    let long = "i".repeat(1025);
    let no_long = format!("there is no task {}... (1025 bytes)", &long[..100]);
    for (blocked_by, code, says) in [
        (
            json!(["open", "held", "open"]),
            "invalid",
            "`blocked_by` has open twice",
        ),
        (
            json!(["open", "new"]),
            "invalid",
            "a task cannot wait for itself",
        ),
        (
            json!(["open", ZERO]),
            "invalid",
            "`blocked_by` must not contain U+0000",
        ),
        (
            json!(["open", "gone", "held"]),
            "no_such_task",
            "there is no task gone",
        ),
        (json!(["Open"]), "no_such_task", "there is no task Open"),
        (json!([""]), "no_such_task", "there is no task \"\""),
        (json!([long]), "no_such_task", &no_long),
    ] {
        let refused = json!({"error": says, "code": code});
        assert_eq!(c.ask(create(blocked_by)).await, refused);
    }

    let list = "a sequence";
    let text = "a string";
    let mut bad = Vec::new();
    for (blocked_by, wanted) in [
        (json!("open"), list),
        (json!(5), list),
        (json!(true), list),
        (json!({"id": "open"}), list),
        (json!(["open", 5]), text),
        (json!([null]), text),
        (json!([["open"]]), text),
        (json!([{"id": "open"}]), text),
    ] {
        bad.push((create(blocked_by).to_string(), format!("expected {wanted}")));
    }
    let twice = create(json!(["open"])).to_string();
    let twice = twice.replacen('{', r#"{"blocked_by":[],"#, 1);
    bad.push((twice, "duplicate field `blocked_by`".into()));
    assert_bad_requests(&mut c, bad).await;
    assert_eq!(contents(&mut c).await, before);

    let insert = json!({"op":"insert_task","id":"new","title":"x","blocked_by":["open"]});
    assert_eq!(c.ask(insert).await, json!({"ok": true}), "it ignores them");
    let t = c.ask(json!({"op":"get_task","id":"new"})).await;
    assert_eq!(t["task"]["blocked_by"], json!([]));
}

/// Each request must be a bad request that says what is wrong with it.
async fn assert_bad_requests(c: &mut Client, requests: Vec<(String, String)>) {
    for (request, says) in requests {
        let r = c.raw(&request).await;
        let text = r["error"].as_str().unwrap();
        assert!(
            text.starts_with("bad request: ") && text.contains(&says),
            "{request}: {r}"
        );
        assert_eq!(r.get("code"), None, "{r}");
    }
}

#[tokio::test]
async fn remove_blocker_needs_the_two_ids_of_a_link_and_nothing_else() {
    let mut c = board().await;
    let create = json!({"op":"create_task","id":"waits","title":"x","created_by":"lead",
        "blocked_by":["open"]});
    assert_eq!(c.ask(create).await, json!({"created": true}));
    let before = contents(&mut c).await;
    let long = "i".repeat(100_000);
    for (id, blocker) in [
        ("open", "waits"),
        ("waits", "waits"),
        ("waits", "held"),
        ("waits", "Open"),
        ("gone", "open"),
        ("waits", ""),
        ("waits", ZERO),
        (&long, &long),
    ] {
        let r = c
            .ask(json!({"op":"remove_blocker","id":id,"blocker":blocker}))
            .await;
        assert_eq!(r, json!({"removed": false}));
    }

    let request = json!({"op":"remove_blocker","id":"waits","blocker":"open"});
    let mut bad = Vec::new();
    for field in ["id", "blocker"] {
        let mut less = request.clone();
        less.as_object_mut().unwrap().remove(field);
        bad.push((less.to_string(), format!("missing field `{field}`")));
        for value in [Value::Null, json!(5), json!(["open"])] {
            let mut other = request.clone();
            other[field] = value;
            bad.push((other.to_string(), "expected a string".into()));
        }
    }
    for field in ["expected_version", "blocked_by", "task"] {
        let mut more = request.clone();
        more[field] = 0.into();
        bad.push((more.to_string(), format!("unknown field `{field}`")));
    }
    assert_bad_requests(&mut c, bad).await;
    assert_eq!(contents(&mut c).await, before);
    assert_eq!(c.ask(request).await, json!({"removed": true}));
}

/// Someone deleted the task t by hand, and its links are left.
#[tokio::test]
async fn a_new_task_whose_id_is_left_in_links_is_refused_until_they_are_removed() {
    let db = database().await;
    let mut board = Snapshot::default();
    board.tasks = vec![Task::new("a", "x"), Task::new("b", "x")];
    board.links = vec![Link::new("b", "t"), Link::new("t", "a")];
    db.restore(&board, 0).await.unwrap();
    let mut c = Client::connect(serve(db).await).await;
    let b = c.ask(json!({"op":"get_task","id":"b"})).await["task"].take();
    let missing = json!([{"id":"t","state":"missing"}]);
    assert_eq!(
        (&b["state"], &b["blocked_by"]),
        (&"waiting".into(), &missing)
    );

    let create = json!({"op":"create_task","id":"t","title":"x","created_by":"lead"});
    let refused = json!({"code": "has_links", "error":
        "t is in links that a deleted task left: b waits for t, t waits for a; remove them first"});
    for request in [
        json!({"op":"insert_task","id":"t","title":"x"}),
        create.clone(),
    ] {
        assert_eq!(c.ask(request).await, refused);
    }
    for (id, blocker) in [("b", "t"), ("t", "a")] {
        let remove = json!({"op":"remove_blocker","id":id,"blocker":blocker});
        assert_eq!(c.ask(remove).await, json!({"removed": true}));
    }
    assert_eq!(c.ask(create).await, json!({"created": true}));
}

/// The first request is the one docs/USAGE.md shows. The task is made at the store, long
/// before the server changes it.
#[tokio::test]
async fn an_open_task_and_an_ended_claim_can_be_assigned_to_a_name_or_to_anyone() {
    let shown = r#"{"op":"assign_task","id":"t1","assignee":"box","expected_version":0}"#;
    assert!(include_str!("../../../docs/USAGE.md").contains(shown));
    let db = database().await;
    db.insert_task("t1", "x", 0).await.unwrap();
    let mut c = Client::connect(serve(db).await).await;
    let get = json!({"op":"get_task","id":"t1"});
    let mut expected = c.ask(get.clone()).await["task"].take();

    let before = unix_now();
    assert_eq!(c.raw(shown).await, json!({"assigned": true}));
    let task = c.ask(get.clone()).await["task"].take();
    let changed = task["updated_at"].as_i64().unwrap();
    assert!((before..=unix_now()).contains(&changed), "{task}");
    expected["assignee"] = "box".into();
    expected["version"] = 1.into();
    expected["updated_at"] = changed.into();
    assert_eq!(task, expected);

    let claim = |owner: &str, version: i64| json!({"op":"claim_task","id":"t1","owner":owner,"expected_version":version,"ttl":0});
    let stale = c.ask(claim("box/w3", 0)).await;
    assert_eq!(stale, json!({"claimed": false}));
    assert_eq!(c.ask(claim("box/w3", 1)).await["claimed"], true);
    let to_anyone = json!({"op":"assign_task","id":"t1","assignee":null,"expected_version":2});
    assert_eq!(c.ask(to_anyone).await, json!({"assigned": true}));
    let task = c.ask(get).await["task"].take();
    expected["assignee"] = Value::Null;
    expected["version"] = 3.into();
    expected["updated_at"] = task["updated_at"].clone();
    assert_eq!(task, expected, "open and unowned again");
    assert_eq!(c.ask(claim("pc/alice", 3)).await["claimed"], true);
}

#[tokio::test]
async fn an_assignment_that_cannot_be_made_is_false_and_changes_nothing() {
    let mut c = board().await;
    c.ask(json!({"op":"insert_task","id":"new","title":"x"}))
        .await;
    let claim = json!({"op":"claim_task","id":"open","owner":"ann","expected_version":0});
    assert_eq!(c.ask(claim).await["claimed"], true);
    let done = json!({"op":"finish_task","id":"open","owner":"ann","version":1,"outcome":"done"});
    assert_eq!(c.ask(done).await["finished"], true);
    let before = contents(&mut c).await;
    for (why, id, version) in [
        ("another version", "new", 1),
        ("the version before the claim", "lapsed", 0),
        ("a live claim", "held", 1),
        ("a finished task", "open", 1),
        ("no such task", "t9", 0),
    ] {
        let r = c
            .ask(json!({"op":"assign_task","id":id,"assignee":"pc","expected_version":version}))
            .await;
        assert_eq!(r, json!({"assigned": false}), "{why}");
    }
    assert_eq!(contents(&mut c).await, before);
}

/// Without an `assignee` the sender may have forgotten or misspelled it. Read as null, that
/// would open the task to everyone.
#[tokio::test]
async fn assign_task_needs_every_field_and_refuses_one_it_does_not_know() {
    let mut c = board().await;
    let before = contents(&mut c).await;
    let request = json!({"op":"assign_task","id":"open","assignee":"pc","expected_version":0});
    let mut bad = Vec::new();
    for field in ["id", "assignee", "expected_version"] {
        let mut less = request.clone();
        less.as_object_mut().unwrap().remove(field);
        bad.push((less, format!("missing field `{field}`")));
    }
    for field in ["owner", "version", "now"] {
        let mut more = request.clone();
        more[field] = 0.into();
        bad.push((more, format!("unknown field `{field}`")));
    }
    let mut number = request;
    number["assignee"] = 5.into();
    bad.push((number, "invalid type: integer `5`".into()));
    for (request, says) in bad {
        let r = c.ask(request).await;
        let text = r["error"].as_str().unwrap();
        assert!(
            text.starts_with("bad request: ") && text.contains(&says),
            "{r}"
        );
        assert_eq!(r.get("code"), None, "{r}");
    }
    assert_eq!(contents(&mut c).await, before);
}

#[tokio::test]
async fn a_task_is_cancelled_and_reopened_at_the_version_that_was_read() {
    let cancel = r#"{"op":"cancel_task","id":"t1","expected_version":0}"#;
    let reopen = r#"{"op":"reopen_task","id":"t1","expected_version":1}"#;
    for shown in [cancel, reopen] {
        assert!(include_str!("../../../docs/USAGE.md").contains(shown));
    }
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    let get = json!({"op":"get_task","id":"t1"});
    let mut expected = c.ask(get.clone()).await["task"].take();

    assert_eq!(c.raw(reopen).await, json!({"reopened": false}), "open");
    let before = unix_now();
    assert_eq!(c.raw(cancel).await, json!({"cancelled": true}));
    assert_eq!(c.raw(cancel).await, json!({"cancelled": false}), "again");
    let task = c.ask(get.clone()).await["task"].take();
    expected["state"] = "cancelled".into();
    expected["version"] = 1.into();
    expected["updated_at"] = changed_since(before, &task).into();
    assert_eq!(task, expected);
    let listed = c.ask(json!({"op":"list_tasks","state":"cancelled"})).await;
    assert_eq!(listed["tasks"][0]["id"], "t1");

    let before = unix_now();
    assert_eq!(c.raw(reopen).await, json!({"reopened": true}));
    assert_eq!(c.raw(reopen).await, json!({"reopened": false}), "again");
    let task = c.ask(get).await["task"].take();
    expected["state"] = "open".into();
    expected["version"] = 2.into();
    expected["updated_at"] = changed_since(before, &task).into();
    assert_eq!(task, expected);
}

#[tokio::test]
async fn a_task_in_a_misspelled_repo_is_replaced_as_usage_md_says() {
    let advice = include_str!("../../../docs/USAGE.md")
        .lines()
        .find(|l| l.contains("If the name is wrong"))
        .unwrap();
    let step = "cancel](#cancel-and-reopen) the wrong one at the `version` that `get_task` shows";
    assert!(advice.contains(step), "{advice}");
    assert!(!advice.contains("claim the task"), "{advice}");

    let mut c = start().await;
    let create = |id: &str, repo: &str| json!({"op":"create_task","id":id,"title":"x","created_by":"p/lead","repo":repo});
    c.ask(create("a", "web")).await;
    assert!(c.ask(create("wrong", "Web")).await["hint"].is_string());
    let version = c.ask(json!({"op":"get_task","id":"wrong"})).await["task"]["version"].clone();
    c.ask(create("right", "web")).await;
    let cancel = json!({"op":"cancel_task","id":"wrong","expected_version":version});
    assert_eq!(c.ask(cancel).await, json!({"cancelled": true}));

    assert!(c.ask(create("held", "Web")).await["hint"].is_string());
    c.ask(json!({"op":"claim_task","id":"held","owner":"p/l","expected_version":0}))
        .await;
    let cancel = json!({"op":"cancel_task","id":"held","expected_version":1});
    assert_eq!(c.ask(cancel).await, json!({"cancelled": false}));
}

#[tokio::test]
async fn a_higher_version_shows_a_reopen_even_if_the_task_has_failed_again() {
    let row = include_str!("../../../docs/TUNNEL.md")
        .lines()
        .find(|l| l.starts_with("| `task_reopen` |"))
        .unwrap();
    let sign = "a `version` higher than the `expected_version` you sent shows that it was reopened";
    assert!(row.contains(sign), "{row}");

    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    c.ask(json!({"op":"claim_task","id":"t1","owner":"ann","expected_version":0}))
        .await;
    c.ask(json!({"op":"finish_task","id":"t1","owner":"ann","version":1,"outcome":"failed"}))
        .await;
    let reopen = json!({"op":"reopen_task","id":"t1","expected_version":1});
    assert_eq!(c.ask(reopen.clone()).await, json!({"reopened": true}));
    c.ask(json!({"op":"claim_task","id":"t1","owner":"bob","expected_version":2}))
        .await;
    c.ask(json!({"op":"finish_task","id":"t1","owner":"bob","version":3,"outcome":"failed"}))
        .await;
    let task = c.ask(json!({"op":"get_task","id":"t1"})).await;
    assert_eq!(task["task"]["state"], "failed");
    assert_eq!(task["task"]["version"], 3);
    assert_eq!(c.ask(reopen).await, json!({"reopened": false}));
}

#[tokio::test]
async fn an_ended_claim_can_be_cancelled_over_the_wire() {
    let mut c = board().await;
    let get = json!({"op":"get_task","id":"lapsed"});
    let mut expected = c.ask(get.clone()).await["task"].take();

    let before = unix_now();
    let cancel = json!({"op":"cancel_task","id":"lapsed","expected_version":1});
    assert_eq!(c.ask(cancel).await, json!({"cancelled": true}));
    let task = c.ask(get).await["task"].take();
    expected["state"] = "cancelled".into();
    expected["owner"] = Value::Null;
    expected["lease_until"] = Value::Null;
    expected["version"] = 2.into();
    expected["updated_at"] = changed_since(before, &task).into();
    assert_eq!(task, expected);
}

#[tokio::test]
async fn a_cancel_or_reopen_that_cannot_be_made_is_false_and_changes_nothing() {
    let mut c = board().await;
    let claim = json!({"op":"claim_task","id":"open","owner":"ann","expected_version":0});
    assert_eq!(c.ask(claim).await["claimed"], true);
    let done = json!({"op":"finish_task","id":"open","owner":"ann","version":1,"outcome":"done"});
    assert_eq!(c.ask(done).await["finished"], true);
    let before = contents(&mut c).await;
    for (op, key, why, id, version) in [
        ("cancel_task", "cancelled", "a live claim", "held", 1),
        ("cancel_task", "cancelled", "another version", "lapsed", 0),
        ("cancel_task", "cancelled", "a done task", "open", 2),
        ("cancel_task", "cancelled", "no such task", "t9", 0),
        ("reopen_task", "reopened", "a done task", "open", 2),
        ("reopen_task", "reopened", "a claimed task", "held", 1),
        ("reopen_task", "reopened", "no such task", "t9", 0),
    ] {
        let r = c
            .ask(json!({"op":op,"id":id,"expected_version":version}))
            .await;
        assert_eq!(r, json!({ key: false }), "{op}: {why}");
    }
    assert_eq!(contents(&mut c).await, before);
}

#[tokio::test]
async fn cancel_task_and_reopen_task_need_every_field_and_refuse_one_they_do_not_know() {
    let mut c = board().await;
    let before = contents(&mut c).await;
    let mut bad = Vec::new();
    for op in ["cancel_task", "reopen_task"] {
        let request = json!({"op":op,"id":"open","expected_version":0});
        for field in ["id", "expected_version"] {
            let mut less = request.clone();
            less.as_object_mut().unwrap().remove(field);
            bad.push((less.to_string(), format!("missing field `{field}`")));
        }
        for field in ["owner", "version", "now"] {
            let mut more = request.clone();
            more[field] = 0.into();
            bad.push((more.to_string(), format!("unknown field `{field}`")));
        }
    }
    assert_bad_requests(&mut c, bad).await;
    assert_eq!(contents(&mut c).await, before);
}

/// A task with a blocker, a name, a repo limit and a task behind it keeps all of them
/// through a cancel and a reopen.
#[tokio::test]
async fn a_waiting_task_keeps_its_links_name_and_repo_limit_through_a_cancel_and_reopen() {
    let mut c = start().await;
    let create = |id: &str, blockers: Value| {
        json!({"op":"create_task","id":id,"title":"x","created_by":"server/lead",
            "repo":"web","assignee":"box","blocked_by":blockers})
    };
    for (id, blockers) in [
        ("t1", json!([])),
        ("t2", json!(["t1"])),
        ("t3", json!(["t2"])),
    ] {
        assert_eq!(c.ask(create(id, blockers)).await["created"], true);
    }
    let set = |limit: i64| json!({"op":"set_repo_limit","repo":"web","limit":limit});
    assert_eq!(c.ask(set(0)).await, json!({"ok": true}));
    let get = json!({"op":"get_task","id":"t2"});
    let mut expected = c.ask(get.clone()).await["task"].take();
    assert_eq!(expected["state"], "waiting");

    let before = unix_now();
    let cancel = json!({"op":"cancel_task","id":"t2","expected_version":0});
    assert_eq!(c.ask(cancel).await, json!({"cancelled": true}));
    let task = c.ask(get.clone()).await["task"].take();
    expected["state"] = "cancelled".into();
    expected["version"] = 1.into();
    expected["updated_at"] = changed_since(before, &task).into();
    assert_eq!(task, expected);

    let before = unix_now();
    let reopen = json!({"op":"reopen_task","id":"t2","expected_version":1});
    assert_eq!(c.ask(reopen).await, json!({"reopened": true}));
    let task = c.ask(get).await["task"].take();
    expected["state"] = "waiting".into();
    expected["version"] = 2.into();
    expected["updated_at"] = changed_since(before, &task).into();
    assert_eq!(task, expected);

    let claim = |id: &str, owner: &str, version: i64| json!({"op":"claim_task","id":id,"owner":owner,"expected_version":version});
    assert_eq!(c.ask(claim("t2", "box/a", 2)).await["code"], "waiting");
    let free = json!({"op":"remove_blocker","id":"t2","blocker":"t1"});
    assert_eq!(c.ask(free).await, json!({"removed": true}));
    assert_eq!(c.ask(claim("t2", "pc/a", 2)).await["code"], "not_for_you");
    assert_eq!(c.ask(claim("t2", "box/a", 2)).await["code"], "repo_full");
    assert_eq!(c.ask(set(1)).await, json!({"ok": true}));
    assert_eq!(c.ask(claim("t2", "box/a", 2)).await["claimed"], true);
}

/// A failed first task holds the whole chain. Reopened and done, the rest follows with
/// its links as they were made.
#[tokio::test]
async fn a_chain_with_a_failed_first_task_goes_on_once_it_is_reopened_and_done() {
    let mut c = start().await;
    for (id, blockers) in [
        ("t1", json!([])),
        ("t2", json!(["t1"])),
        ("t3", json!(["t2"])),
    ] {
        let create = json!({"op":"create_task","id":id,"title":"x","created_by":"server/lead",
            "blocked_by":blockers});
        assert_eq!(c.ask(create).await, json!({"created": true}));
    }
    let claim = |id: &str, version: i64| json!({"op":"claim_task","id":id,"owner":"ann","expected_version":version});
    let end = |id: &str, version: i64, outcome: &str| json!({"op":"finish_task","id":id,"owner":"ann","version":version,"outcome":outcome});
    assert_eq!(c.ask(claim("t1", 0)).await["claimed"], true);
    assert_eq!(c.ask(end("t1", 1, "failed")).await["finished"], true);
    assert_eq!(
        c.ask(claim("t2", 0)).await,
        json!({"error": "t2 is waiting for t1 (failed)", "code": "waiting"})
    );

    let reopen = json!({"op":"reopen_task","id":"t1","expected_version":1});
    assert_eq!(c.ask(reopen).await, json!({"reopened": true}));
    for (id, blocker, version) in [("t2", "t1", 0), ("t3", "t2", 0)] {
        let get = json!({"op":"get_task","id":id});
        let task = c.ask(get).await["task"].take();
        assert_eq!(task["state"], "waiting", "{task}");
        assert_eq!(task["version"], version, "{task}");
        assert_eq!(task["blocked_by"][0]["id"], blocker, "{task}");
    }

    for (id, version) in [("t1", 2), ("t2", 0), ("t3", 0)] {
        assert_eq!(c.ask(claim(id, version)).await["claimed"], true, "{id}");
        let done = end(id, version + 1, "done");
        assert_eq!(c.ask(done).await["finished"], true, "{id}");
    }
}

/// Renewing, finishing and releasing hand nothing out.
#[tokio::test]
async fn a_holder_that_does_not_show_briefs_can_still_renew_and_end_its_claim() {
    let mut c = board_with_briefs().await;
    let holder = |op: &str| json!({"op":op,"id":"held","owner":"ann","version":1});
    let mut renew = holder("renew_lease");
    renew["ttl"] = 60.into();
    assert_eq!(c.ask(renew).await["extended"], true);
    let r = c.ask(holder("release_task")).await;
    assert_eq!(r, json!({"released": true}));
}

#[tokio::test]
async fn a_task_without_a_brief_is_handed_out_whether_or_not_the_client_shows_briefs() {
    let mut c = start().await;
    for (id, shows) in [("t1", None), ("t2", Some(false)), ("t3", Some(true))] {
        c.ask(json!({"op":"create_task","id":id,"title":"x","created_by":"lead","repo":"web"}))
            .await;
        let mut claim =
            json!({"op":"claim_task","id":id,"owner":"ann","expected_version":0,"ttl":0});
        let mut takeover =
            json!({"op":"reclaim_expired","id":id,"owner":"bob","version":1,"ttl":60});
        if let Some(shows) = shows {
            claim["shows_brief"] = shows.into();
            takeover["shows_brief"] = shows.into();
        }
        assert_eq!(c.ask(claim).await["claimed"], true, "{id}");
        assert_eq!(c.ask(takeover).await["reclaimed"], true, "{id}");
    }
}

/// A task that is made just after the server looked for it could have a brief, so the
/// claim is not even tried: a `ttl` that every claim refuses shows that.
#[tokio::test]
async fn a_task_that_is_not_there_is_not_handed_out() {
    let mut c = start().await;
    for (mut request, key) in [
        (
            json!({"op":"claim_task","id":"t1","owner":"ann","expected_version":0}),
            "claimed",
        ),
        (
            json!({"op":"reclaim_expired","id":"t1","owner":"ann","version":1}),
            "reclaimed",
        ),
    ] {
        for ttl in [60, 28_801] {
            request["ttl"] = ttl.into();
            let r = c.ask(request.clone()).await;
            assert_eq!(r, json!({ key: false }), "{request}");
        }
        request["shows_brief"] = true.into();
        let r = c.ask(request.clone()).await;
        assert!(r["error"].as_str().unwrap().contains("ttl"), "{r}");
        request["ttl"] = 60.into();
        assert_eq!(c.ask(request.clone()).await, json!({ key: false }));
    }
}

#[tokio::test]
async fn a_claim_in_a_full_repo_is_refused_and_says_when_the_next_lease_ends() {
    let db = database().await;
    db.set_repo_limit("web", Some(1)).await.unwrap();
    let mut c = Client::connect(serve(db).await).await;
    for id in ["held", "lapsed", "open"] {
        let create = json!({"op":"create_task","id":id,"title":"x","created_by":"lead",
            "repo":"web"});
        assert_eq!(c.ask(create).await, json!({"created": true}));
    }
    for (id, ttl) in [("lapsed", 0), ("held", 600)] {
        let claim = json!({"op":"claim_task","id":id,"owner":"ann","expected_version":0,
            "ttl":ttl});
        assert_eq!(c.ask(claim).await["claimed"], true, "{id}");
    }
    let before = contents(&mut c).await;
    let ends = c.ask(json!({"op":"get_task","id":"held"})).await["task"]["lease_until"].clone();

    let claim = json!({"op":"claim_task","id":"open","owner":"bob","expected_version":0});
    let takeover = json!({"op":"reclaim_expired","id":"lapsed","owner":"bob","version":1,
        "ttl":60});
    let says = format!("web is full: 1 claimed, the limit is 1; the next lease ends at {ends}");
    for request in [&claim, &takeover] {
        let refused = json!({"error": says, "code": "repo_full"});
        assert_eq!(c.ask(request.clone()).await, refused, "{request}");
    }
    assert_eq!(contents(&mut c).await, before);
    let release = json!({"op":"release_task","id":"held","owner":"ann","version":1});
    assert_eq!(c.ask(release).await["released"], true);
    assert_eq!(c.ask(claim).await["claimed"], true);
}

/// The requests are the ones docs/USAGE.md shows. A repo needs no task to have a limit.
#[tokio::test]
async fn a_repo_can_be_given_a_limit_and_is_listed_with_its_claims() {
    let set = r#"{"op":"set_repo_limit","repo":"web","limit":2}"#;
    let list = r#"{"op":"list_repos"}"#;
    for shown in [set, list] {
        assert!(include_str!("../../../docs/USAGE.md").contains(shown));
    }
    let mut c = start().await;
    assert_eq!(c.raw(list).await, json!({"repos": []}));
    assert_eq!(c.raw(set).await, json!({"ok": true}));
    let empty = json!({"repos": [{"repo": "web", "limit": 2, "claimed": 0}]});
    assert_eq!(c.raw(list).await, empty);

    for (id, repo) in [("t1", "web"), ("t2", "org/api"), ("t3", "docs")] {
        let create = json!({"op":"create_task","id":id,"title":"x","created_by":"lead",
            "repo":repo});
        assert_eq!(c.ask(create).await["created"], true);
    }
    for (id, ttl) in [("t1", 600), ("t2", 0), ("t3", 600)] {
        let claim = json!({"op":"claim_task","id":id,"owner":"ann","expected_version":0,
            "ttl":ttl});
        assert_eq!(c.ask(claim).await["claimed"], true);
    }
    let done = json!({"op":"finish_task","id":"t3","owner":"ann","version":1,"outcome":"done"});
    assert_eq!(c.ask(done).await["finished"], true);
    let listed = json!({"repos": [
        {"repo": "org/api", "limit": null, "claimed": 0},
        {"repo": "web", "limit": 2, "claimed": 1},
    ]});
    assert_eq!(c.raw(list).await, listed);
}

/// The task is made all the same. `harbormaster set-repo-limit` has the same rule and words.
#[tokio::test]
async fn a_task_in_a_repo_that_is_new_beside_others_gets_a_hint_with_their_names() {
    let mut c = start().await;
    let create = |id: &str, repo: Value| json!({"op":"create_task","id":id,"title":"x","created_by":"lead","repo":repo});
    let hinted = |repo: &str, others: &str| {
        let hint = format!(
            "is {repo} spelled right? It has no limit and no other unfinished task. The repos \
             that have either: {others}"
        );
        json!({"created": true, "hint": hint})
    };
    let plain = json!({"created": true});
    for (id, repo) in [
        ("t1", json!("web")),
        ("t2", json!("web")),
        ("t3", Value::Null),
    ] {
        assert_eq!(c.ask(create(id, repo)).await, plain, "{id}");
    }
    let limit = json!({"op":"set_repo_limit","repo":"org/api","limit":1});
    assert_eq!(c.ask(limit).await, json!({"ok": true}));

    let reply = c.ask(create("t4", "Web".into())).await;
    assert_eq!(reply, hinted("Web", "org/api, web"));
    assert!(include_str!("../../../docs/USAGE.md").contains(&reply.to_string()));
    let again = c.ask(create("t4", "Web".into())).await;
    assert_eq!(again, json!({"created": false}));
    for (id, repo) in [("t5", "Web"), ("t6", "org/api")] {
        assert_eq!(c.ask(create(id, repo.into())).await, plain, "{id}");
    }
    let reply = c.ask(create("t7", "web\u{200b}".into())).await;
    assert_eq!(reply, hinted(r#""web\u{200b}""#, "Web, org/api, web"));
    let made = c.ask(json!({"op":"get_task","id":"t7"})).await;
    assert_eq!(made["task"]["repo"], "web\u{200b}", "as it was sent");

    for i in 0..17 {
        let name = format!("a{i:02}");
        c.ask(create(&name, name.as_str().into())).await;
    }
    let hint = c.ask(create("t8", "wbe".into())).await["hint"].take();
    let hint = hint.as_str().unwrap();
    assert!(hint.ends_with(", a16, org/api, web and 1 more"), "{hint}");
}

#[tokio::test]
async fn a_limit_is_0_or_more_or_null() {
    let mut c = start().await;
    let set = |limit: Value| json!({"op":"set_repo_limit","repo":"web","limit":limit});
    let list = json!({"op":"list_repos"});
    for limit in [0, 1, i64::MAX] {
        assert_eq!(c.ask(set(limit.into())).await, json!({"ok": true}));
        assert_eq!(c.ask(list.clone()).await["repos"][0]["limit"], limit);
    }
    let before = contents(&mut c).await;
    for limit in [-1, i64::MIN] {
        let refused = json!({"error": format!("`limit` must be 0 or more, not {limit}"),
            "code": "invalid"});
        assert_eq!(c.ask(set(limit.into())).await, refused);
    }
    for limit in [json!(i64::MAX as u64 + 1), json!(1.5), json!("2")] {
        let r = c.ask(set(limit.clone())).await;
        let text = r["error"].as_str().unwrap();
        assert!(text.starts_with("bad request: "), "{limit}: {r}");
        assert_eq!(r.get("code"), None, "{r}");
    }
    assert_eq!(contents(&mut c).await, before);
    for _ in 0..2 {
        assert_eq!(c.ask(set(Value::Null)).await, json!({"ok": true}));
        assert_eq!(c.ask(list.clone()).await, json!({"repos": []}));
    }
}

/// A limit under a name that no task can have would never count.
#[tokio::test]
async fn a_limit_needs_a_name_that_a_task_can_have() {
    let mut c = start().await;
    let set = |repo: &str| json!({"op":"set_repo_limit","repo":repo,"limit":1});
    let longest = "r".repeat(200);
    assert_eq!(c.ask(set(&longest)).await, json!({"ok": true}));
    let before = contents(&mut c).await;
    let too_long = "r".repeat(201);
    for bad in ["", &too_long, "a b", "a\nb", "a\0b", "org/", "/web", "a//b"] {
        let r = c.ask(set(bad)).await;
        assert_eq!(r["code"], "invalid", "{bad:?}: {r}");
        assert!(r["error"].as_str().unwrap().contains("`repo`"), "{r}");
    }
    assert_eq!(contents(&mut c).await, before);
}

#[tokio::test]
async fn failed_finish_and_lapsed_claims_are_recorded_but_a_release_is_not() {
    let db = database().await;
    let mut c = Client::connect(serve(Arc::clone(&db)).await).await;
    for id in [
        "failed",
        "done",
        "released",
        "reclaimed",
        "assigned",
        "cancelled",
    ] {
        assert_eq!(
            c.ask(json!({"op":"insert_task","id":id,"title":"x"})).await,
            json!({"ok": true})
        );
    }
    for (id, ttl) in [
        ("failed", 3600),
        ("done", 3600),
        ("released", 3600),
        ("reclaimed", 0),
        ("assigned", 0),
        ("cancelled", 0),
    ] {
        let r = c
            .ask(json!({"op":"claim_task","id":id,"owner":"ann",
                "expected_version":0,"ttl":ttl}))
            .await;
        assert_eq!(r["claimed"], true, "{id}: {r}");
    }

    let before = unix_now();
    for request in [
        json!({"op":"finish_task","id":"failed","owner":"ann","version":1,
            "outcome":"failed"}),
        json!({"op":"finish_task","id":"done","owner":"ann","version":1,
            "outcome":"done"}),
        json!({"op":"release_task","id":"released","owner":"ann","version":1}),
        json!({"op":"reclaim_expired","id":"reclaimed","owner":"bob","version":1,"ttl":60}),
        json!({"op":"assign_task","id":"assigned","assignee":"pc","expected_version":1}),
        json!({"op":"cancel_task","id":"cancelled","expected_version":1}),
    ] {
        let r = c.ask(request.clone()).await;
        assert!(
            r["finished"] == true
                || r["released"] == true
                || r["reclaimed"] == true
                || r["assigned"] == true
                || r["cancelled"] == true,
            "{request}: {r}"
        );
    }
    let after = unix_now();

    let failures = db.list_failures().await.unwrap();
    assert_eq!(failures.len(), 4, "{failures:?}");
    for (task, kind) in [
        ("failed", "failed"),
        ("reclaimed", "lapsed"),
        ("assigned", "lapsed"),
        ("cancelled", "lapsed"),
    ] {
        let got: Vec<_> = failures.iter().filter(|f| f.task == task).collect();
        assert_eq!(got.len(), 1, "{task}: {failures:?}");
        assert_eq!(got[0].claim_version, 1, "{task}");
        assert_eq!(got[0].kind, kind, "{task}");
        assert_eq!(got[0].author, "ann", "{task}");
        assert!(
            (before..=after).contains(&got[0].ts),
            "{task}: {failures:?}"
        );
    }
}

#[tokio::test]
async fn two_clients_racing_a_failed_finish_record_one_failure() {
    let db = database().await;
    let addr = serve(Arc::clone(&db)).await;
    let mut a = Client::connect(addr).await;
    let mut b = Client::connect(addr).await;
    assert_eq!(
        a.ask(json!({"op":"insert_task","id":"t","title":"x"}))
            .await,
        json!({"ok": true})
    );
    let r = a
        .ask(json!({"op":"claim_task","id":"t","owner":"ann","expected_version":0,"ttl":3600}))
        .await;
    assert_eq!(r["claimed"], true, "{r}");
    let request = json!({"op":"finish_task","id":"t","owner":"ann","version":1,
        "outcome":"failed"});
    let (ra, rb) = tokio::join!(a.ask(request.clone()), b.ask(request));
    assert_eq!(
        [&ra, &rb].iter().filter(|r| r["finished"] == true).count(),
        1,
        "{ra} {rb}"
    );
    let failures = db.list_failures().await.unwrap();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(
        (
            failures[0].task.as_str(),
            failures[0].claim_version,
            failures[0].kind.as_str()
        ),
        ("t", 1, "failed")
    );
}

/// Without a `limit` the sender may have forgotten or misspelled it. Read as null, that
/// would lift the limit.
#[tokio::test]
async fn the_requests_for_limits_refuse_a_missing_and_an_unknown_field() {
    let mut c = start().await;
    let set = json!({"op":"set_repo_limit","repo":"web","limit":1});
    assert_eq!(c.ask(set.clone()).await, json!({"ok": true}));
    let before = contents(&mut c).await;
    let mut bad = Vec::new();
    for field in ["repo", "limit"] {
        let mut less = set.clone();
        less.as_object_mut().unwrap().remove(field);
        bad.push((less, format!("missing field `{field}`")));
    }
    for mut more in [set, json!({"op":"list_repos"})] {
        more["max_claims"] = 5.into();
        bad.push((more, "unknown field `max_claims`".into()));
    }
    for (request, says) in bad {
        let r = c.ask(request).await;
        let text = r["error"].as_str().unwrap();
        assert!(
            text.starts_with("bad request: ") && text.contains(&says),
            "{r}"
        );
        assert_eq!(r.get("code"), None, "{r}");
    }
    assert_eq!(contents(&mut c).await, before);
}

/// A failure that a client reports, as short as it may be.
fn report(id: &str, task: &str) -> Value {
    json!({"op":"report_failure","id":id,"task":task,"claim_version":1,"kind":"test",
        "author":"pc/ann","summary":"broke"})
}

async fn listed_failures(c: &mut Client, request: Value) -> Vec<String> {
    let reply = c.ask(request).await;
    let rows = reply["failures"].as_array();
    let rows = rows.unwrap_or_else(|| panic!("{reply}")).iter();
    rows.map(|f| f["id"].as_str().unwrap().to_owned()).collect()
}

/// The requests are the ones docs/USAGE.md shows.
#[tokio::test]
async fn failures_are_reported_read_and_listed() {
    let usage = include_str!("../../../docs/USAGE.md");
    let whole = r#"{"op":"report_failure","id":"f1","task":"t1","claim_version":1,"kind":"test","author":"pc/alice","summary":"the login test timed out","start_commit":"3f2a9c1","fingerprint":"login-timeout","files":[{"name":"src/login.rs","hash":"9b1c","size":812}],"parent":null}"#;
    let get = r#"{"op":"get_failure","id":"f1"}"#;
    let list = r#"{"op":"list_failures","task":"t1","limit":5}"#;
    for shown in [whole, get, list] {
        assert!(usage.contains(shown), "{shown}");
    }
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    let before = unix_now();
    assert_eq!(c.raw(whole).await, json!({"ok": true}));
    let got = c.raw(get).await["failure"].clone();
    let ts = got["ts"].as_i64().unwrap();
    assert!((before..=unix_now()).contains(&ts), "{got}");
    let mut expected: Value = serde_json::from_str(whole).unwrap();
    expected.as_object_mut().unwrap().remove("op");
    expected["ts"] = ts.into();
    assert_eq!(got, expected);
    assert_eq!(c.raw(list).await, json!({"failures": [expected]}));

    let mut child = report("f2", "t1");
    child["parent"] = "f1".into();
    assert_eq!(c.ask(child).await, json!({"ok": true}));
    let got = c.ask(json!({"op":"get_failure","id":"f2"})).await["failure"].clone();
    assert_eq!(got["parent"], "f1");
    for (field, empty) in [
        ("start_commit", json!("")),
        ("fingerprint", json!("")),
        ("files", json!([])),
    ] {
        assert_eq!(got[field], empty, "{field}");
    }
    assert_eq!(
        c.ask(json!({"op":"get_failure","id":"missing"})).await,
        json!({"failure": null})
    );
}

/// The server's clock has moved on by the time a lost reply is noticed.
#[tokio::test]
async fn a_failure_sent_again_is_stored_once_with_its_first_time() {
    let db = database().await;
    db.insert_task("t1", "x", 0).await.unwrap();
    let mut old = crewlog::Failure::new("f1", "t1", 1, "test", "pc/ann", 7, "broke");
    old.start_commit = "abc".into();
    db.insert_failure(&old).await.unwrap();
    let mut c = Client::connect(serve(Arc::clone(&db)).await).await;
    let mut again = report("f1", "t1");
    again["start_commit"] = "abc".into();
    assert_eq!(c.ask(again.clone()).await, json!({"ok": true}));
    assert_eq!(db.list_failures().await.unwrap(), [old]);

    again["summary"] = "another".into();
    let r = c.ask(again).await;
    assert_eq!(r["code"], "already_exists", "{r}");
    assert!(r["error"].as_str().unwrap().contains("summary"), "{r}");
}

#[tokio::test]
async fn a_bad_failure_is_refused_with_its_code() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    let with = |field: &str, value: Value| {
        let mut request = report("f1", "t1");
        request[field] = value;
        request
    };
    let file = json!({"name":"a","hash":"h","size":1});
    for (request, code) in [
        (report("f1", "nowhere"), "no_such_task"),
        (with("parent", json!("missing")), "no_such_failure"),
        (with("parent", json!("f1")), "invalid"),
        (with("id", json!("")), "invalid"),
        (with("id", json!("a\u{0}b")), "invalid"),
        (with("summary", json!("x".repeat(1025))), "invalid"),
        (with("summary", json!("\u{1b}[2J")), "invalid"),
        (with("claim_version", json!(-1)), "invalid"),
        (with("files", json!(vec![file; 33])), "invalid"),
    ] {
        let r = c.ask(request.clone()).await;
        assert_eq!(r["code"], code, "{request}: {r}");
    }
    assert!(
        listed_failures(&mut c, json!({"op":"list_failures"}))
            .await
            .is_empty()
    );
}

/// The start of an id says that the server wrote the record. A client that could take such
/// an id could write one in its name, and hold up the end of a task behind taken ids.
#[tokio::test]
async fn a_client_cannot_report_under_an_id_of_the_servers_own_records() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    for id in ["task-failure-", "task-failure-0123"] {
        let r = c.ask(report(id, "t1")).await;
        assert_eq!(r["code"], "invalid", "{r}");
        assert!(r["error"].as_str().unwrap().contains("task-failure-"));
    }
    for id in ["task-failure", "Task-failure-1", "my-task-failure-1"] {
        assert_eq!(c.ask(report(id, "t1")).await, json!({"ok": true}), "{id}");
    }
}

/// On a board with many failures a session must still see the last ones, and those of the
/// task it is about to take.
#[tokio::test]
async fn the_newest_failures_are_listed_and_a_task_narrows_them() {
    let db = database().await;
    for task in ["t1", "t2"] {
        db.insert_task(task, "x", 0).await.unwrap();
    }
    for i in 0..230 {
        let task = if i == 3 { "t2" } else { "t1" };
        let id = format!("f{i:03}");
        let failure = crewlog::Failure::new(id, task, 1, "test", "ann", i, "broke");
        db.insert_failure(&failure).await.unwrap();
    }
    let mut c = Client::connect(serve(db).await).await;
    let newest = |n: i64| -> Vec<String> { (0..n).map(|i| format!("f{:03}", 229 - i)).collect() };
    let list = json!({"op":"list_failures"});
    assert_eq!(listed_failures(&mut c, list).await, newest(20));
    let list = json!({"op":"list_failures","task":null,"limit":200});
    assert_eq!(listed_failures(&mut c, list).await, newest(200));
    let list = json!({"op":"list_failures","task":"t2"});
    assert_eq!(listed_failures(&mut c, list).await, ["f003"]);
    let list = json!({"op":"list_failures","task":"missing"});
    assert!(listed_failures(&mut c, list).await.is_empty());
    for (field, value) in [
        ("limit", json!(201)),
        ("limit", json!(-1)),
        ("task", json!("a\u{0}")),
    ] {
        let mut list = json!({"op":"list_failures"});
        list[field] = value;
        let r = c.ask(list).await;
        assert_eq!(r["code"], "invalid", "{r}");
        assert!(r["error"].as_str().unwrap().contains(field), "{r}");
    }
}

#[tokio::test]
async fn a_reported_file_refuses_a_field_it_does_not_know() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t1","title":"x"}))
        .await;
    let mut request = report("f1", "t1");
    request["files"] = json!([{"name":"a","hash":"h","size":1,"extra":2}]);
    let r = c.ask(request).await;
    let text = r["error"].as_str().unwrap_or_default();
    assert!(
        text.starts_with("bad request: ") && text.contains("unknown field `extra`"),
        "{r}"
    );
    assert_eq!(r.get("code"), None, "{r}");
}

#[tokio::test]
async fn failure_requests_refuse_a_missing_and_an_unknown_field() {
    let mut c = start().await;
    let get = json!({"op":"get_failure","id":"f1"});
    let list = json!({"op":"list_failures"});
    let mut bad = Vec::new();
    for field in ["id", "task", "claim_version", "kind", "author", "summary"] {
        bad.push((report("f1", "t1"), field));
    }
    bad.push((get.clone(), "id"));
    let mut bad: Vec<_> = bad
        .into_iter()
        .map(|(mut request, field)| {
            request.as_object_mut().unwrap().remove(field);
            (request, format!("missing field `{field}`"))
        })
        .collect();
    // The time is the server's, as for `received_at` of a note.
    for (request, field) in [
        (report("f1", "t1"), "ts"),
        (report("f1", "t1"), "extra"),
        (get, "extra"),
        (list, "extra"),
    ] {
        let mut request = request;
        request[field] = 1.into();
        bad.push((request, format!("unknown field `{field}`")));
    }
    for (request, says) in bad {
        let r = c.ask(request).await;
        let text = r["error"].as_str().unwrap_or_default();
        assert!(
            text.starts_with("bad request: ") && text.contains(&says),
            "{says}: {r}"
        );
        assert_eq!(r.get("code"), None, "{r}");
    }
}

/// A server with one failure, `f1`.
async fn with_failure() -> (Arc<Db>, Client) {
    let db = database().await;
    db.insert_task("t1", "x", 0).await.unwrap();
    let failure = crewlog::Failure::new("f1", "t1", 1, "test", "ann", 1, "broke");
    db.insert_failure(&failure).await.unwrap();
    let c = Client::connect(serve(Arc::clone(&db)).await).await;
    (db, c)
}

fn event(id: &str) -> Value {
    json!({"op":"add_failure_event","id":id,"failure":"f1","what":"replayed",
        "author":"ann","result":"same again"})
}

fn lesson(id: &str) -> Value {
    json!({"op":"propose_lesson","id":id,"failure":"f1","repo":"web",
        "paths":["src/a.rs"],"text":"check the login test"})
}

#[tokio::test]
async fn an_event_has_the_servers_time_and_sent_again_is_stored_once() {
    let (db, mut c) = with_failure().await;
    let before = unix_now();
    assert_eq!(c.ask(event("e1")).await, json!({"ok": true}));
    let stored = db.get_failure_event("e1").await.unwrap().unwrap();
    assert!((before..=unix_now()).contains(&stored.ts), "{stored:?}");

    let old = crewlog::FailureEvent::new("e0", "f1", 7, "replayed", "ann", "same again");
    db.insert_failure_event(&old).await.unwrap();
    assert_eq!(c.ask(event("e0")).await, json!({"ok": true}));
    assert_eq!(db.get_failure_event("e0").await.unwrap(), Some(old));

    for (field, value, code) in [
        ("result", "another", "already_exists"),
        ("failure", "missing", "already_exists"),
        ("what", "done", "invalid"),
    ] {
        let mut other = event("e0");
        other[field] = value.into();
        let r = c.ask(other).await;
        assert_eq!(r["code"], code, "{r}");
        assert!(r["error"].as_str().unwrap().contains(field), "{r}");
    }
    let mut lost = event("e2");
    lost["failure"] = "missing".into();
    assert_eq!(c.ask(lost).await["code"], "no_such_failure");
    assert_eq!(db.list_failure_events("f1").await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_lesson_starts_as_new_and_sent_again_keeps_its_counts() {
    let (db, mut c) = with_failure().await;
    assert_eq!(c.ask(lesson("l1")).await, json!({"ok": true}));
    assert!(db.count_lesson_shown("l1").await.unwrap());
    assert_eq!(c.ask(lesson("l1")).await, json!({"ok": true}));
    let listed = c.ask(json!({"op":"list_lessons","repo":"web"})).await;
    let expected = json!({"id":"l1","failure":"f1","repo":"web","paths":["src/a.rs"],
        "text":"check the login test","test":null,"state":"new","times_shown":1,
        "times_failed_after":0});
    assert_eq!(listed, json!({"lessons": [expected]}));

    for (field, value, code) in [
        ("text", json!("another"), "already_exists"),
        ("text", json!("a\nb\nc\nd\ne\nf"), "invalid"),
        ("repo", json!("my web"), "invalid"),
        ("paths", json!(vec!["a"; 33]), "invalid"),
    ] {
        let mut other = lesson("l1");
        other[field] = value;
        assert_eq!(c.ask(other).await["code"], code, "{field}");
    }
    let mut lost = lesson("l2");
    lost["failure"] = "missing".into();
    assert_eq!(c.ask(lost).await["code"], "no_such_failure");
}

#[tokio::test]
async fn a_proposed_lesson_keeps_the_test_it_names() {
    let (_db, mut c) = with_failure().await;
    let mut request = lesson("l1");
    request["test"] = json!("login_waits");
    assert_eq!(c.ask(request).await, json!({"ok": true}));
    let got = c.ask(json!({"op":"get_lesson","id":"l1"})).await;
    assert_eq!(got["lesson"]["test"], "login_waits", "{got}");
    let listed = c.ask(json!({"op":"list_lessons","repo":"web"})).await;
    assert_eq!(listed["lessons"][0]["test"], "login_waits", "{listed}");
}

#[tokio::test]
async fn a_lesson_reply_keeps_how_often_it_failed_after() {
    let (db, mut c) = with_failure().await;
    let lesson = crewlog::Lesson::new("l1", "f1", "web", vec!["src/a.rs".into()], "check");
    db.insert_lesson(&lesson).await.unwrap();
    assert!(db.count_lesson_failed_after("l1").await.unwrap());
    assert!(db.count_lesson_failed_after("l1").await.unwrap());
    let got = c.ask(json!({"op":"get_lesson","id":"l1"})).await;
    assert_eq!(got["lesson"]["times_failed_after"], 2, "{got}");
    let listed = c.ask(json!({"op":"list_lessons","repo":"web"})).await;
    assert_eq!(listed["lessons"][0]["times_failed_after"], 2, "{listed}");
}

#[tokio::test]
async fn get_lesson_refuses_a_field_it_does_not_know() {
    let (_db, mut c) = with_failure().await;
    let r = c.ask(json!({"op":"get_lesson","id":"l1","extra":1})).await;
    let text = r["error"].as_str().unwrap_or_default();
    assert!(text.contains("unknown field `extra`"), "{r}");
    assert_eq!(r.get("code"), None, "{r}");
}

/// The first request is the one docs/USAGE.md shows.
#[tokio::test]
async fn lessons_are_listed_by_repo_and_path_a_page_at_a_time() {
    let shown =
        r#"{"op":"list_lessons","repo":"web","paths":["src/login.rs"],"after":"l1","limit":5}"#;
    assert!(include_str!("../../../docs/USAGE.md").contains(shown));
    let (db, mut c) = with_failure().await;
    for i in 0..230 {
        let paths = match i {
            10 => vec![],
            1 | 229 => vec!["src/a.rs".into(), "src/login.rs".into()],
            _ => vec!["src/a.rs".into()],
        };
        let repo = if i == 5 { "api" } else { "web" };
        let lesson = crewlog::Lesson::new(format!("l{i:03}"), "f1", repo, paths, "x");
        db.insert_lesson(&lesson).await.unwrap();
    }
    let mut ids = async |request: Value| -> Vec<String> {
        let reply = c.ask(request).await;
        let rows = reply["lessons"].as_array();
        let rows = rows.unwrap_or_else(|| panic!("{reply}")).iter();
        rows.map(|l| l["id"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(ids(serde_json::from_str(shown).unwrap()).await, ["l229"]);
    let list = json!({"op":"list_lessons","repo":"web","paths":["src/login.rs","x"]});
    assert_eq!(ids(list).await, ["l001", "l010", "l229"]);
    let list = json!({"op":"list_lessons","repo":"web","paths":[],"after":null});
    let first = ids(list).await;
    assert_eq!((first.len(), &*first[19]), (20, "l020"));
    let list = json!({"op":"list_lessons","repo":"web","limit":200});
    let first = ids(list).await;
    assert_eq!((first.len(), &*first[199]), (200, "l200"));
    let list = json!({"op":"list_lessons","repo":"web","limit":200,"after":"l200"});
    assert_eq!(ids(list).await.len(), 29);
    let list = json!({"op":"list_lessons","repo":"api"});
    assert_eq!(ids(list).await, ["l005"]);
    assert!(
        ids(json!({"op":"list_lessons","repo":"none"}))
            .await
            .is_empty()
    );
    for (field, value) in [("limit", json!(201)), ("after", json!("\u{0}"))] {
        let mut list = json!({"op":"list_lessons","repo":"web"});
        list[field] = value;
        assert_eq!(c.ask(list).await["code"], "invalid", "{field}");
    }
}

#[tokio::test]
async fn event_and_lesson_requests_refuse_a_missing_and_an_unknown_field() {
    let mut c = start().await;
    let list = json!({"op":"list_lessons","repo":"web"});
    let mut bad = Vec::new();
    for (request, fields) in [
        (
            event("e1"),
            &["id", "failure", "what", "author", "result"][..],
        ),
        (
            lesson("l1"),
            &["id", "failure", "repo", "paths", "text"][..],
        ),
        (list.clone(), &["repo"][..]),
    ] {
        for field in fields {
            let mut request = request.clone();
            request.as_object_mut().unwrap().remove(*field);
            bad.push((request, format!("missing field `{field}`")));
        }
    }
    // The server sets the time of an event and how a lesson does.
    for (mut request, field) in [
        (event("e1"), "ts"),
        (lesson("l1"), "state"),
        (lesson("l1"), "times_shown"),
        (list, "extra"),
    ] {
        request[field] = 1.into();
        bad.push((request, format!("unknown field `{field}`")));
    }
    for (request, says) in bad {
        let r = c.ask(request).await;
        let text = r["error"].as_str().unwrap_or_default();
        assert!(
            text.starts_with("bad request: ") && text.contains(&says),
            "{says}: {r}"
        );
        assert_eq!(r.get("code"), None, "{r}");
    }
}

#[tokio::test]
async fn a_task_list_says_the_servers_time_only_when_asked_for() {
    let mut c = start().await;
    c.ask(json!({"op":"insert_task","id":"t","title":"x"}))
        .await;
    for plain in [
        json!({"op":"list_tasks"}),
        json!({"op":"list_tasks","with_time":false}),
    ] {
        let r = c.ask(plain).await;
        assert_eq!(r.as_object().unwrap().len(), 1, "{r}");
    }
    let before = unix_now();
    let r = c
        .ask(json!({"op":"list_tasks","state":"open","with_time":true}))
        .await;
    let time = r["time"].as_i64().unwrap();
    assert!((before..=unix_now()).contains(&time), "{r}");
    assert_eq!(r["tasks"][0]["id"], "t");
    let r = c
        .ask(json!({"op":"list_tasks","state":"done","with_time":true}))
        .await;
    assert_eq!(r["tasks"], json!([]));
    assert!(r["time"].is_i64(), "{r}");
}
