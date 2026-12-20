use crewlog::{Note, Store};

pub fn note(id: &str, ts: i64, body: &str) -> Note {
    Note::new(id, ts, "tester", "observation", body)
}

pub async fn migrate_twice_is_harmless<S: Store>(s: &S) {
    s.migrate().await.unwrap();
    s.migrate().await.unwrap();
}

pub async fn duplicate_note_insert_keeps_one<S: Store>(s: &S) {
    s.insert_note(&note("n1", 10, "hello")).await.unwrap();
    s.insert_note(&note("n1", 99, "changed")).await.unwrap();
    assert_eq!(s.count_notes().await.unwrap(), 1);
    assert_eq!(s.get_note("n1").await.unwrap().unwrap().body, "hello");
}

pub async fn get_note_round_trips<S: Store>(s: &S) {
    let n = Note::new("n1", 1_700_000_000, "ann", "decision", "use plain WAL");
    s.insert_note(&n).await.unwrap();
    assert_eq!(s.get_note("n1").await.unwrap(), Some(n));
    assert_eq!(s.get_note("missing").await.unwrap(), None);
    assert_eq!(s.count_notes().await.unwrap(), 1);
}

pub async fn search_finds_keyword_oldest_first<S: Store>(s: &S) {
    s.insert_note(&note("b", 20, "deploy web")).await.unwrap();
    s.insert_note(&note("a", 10, "deploy api")).await.unwrap();
    s.insert_note(&note("c", 30, "fix docs")).await.unwrap();
    let ids: Vec<_> = s
        .search_notes("deploy")
        .await
        .unwrap()
        .into_iter()
        .map(|n| n.id)
        .collect();
    assert_eq!(ids, ["a", "b"]);
    assert!(s.search_notes("zzz").await.unwrap().is_empty());
}

pub async fn new_task_is_open_and_unowned<S: Store>(s: &S) {
    s.insert_task("t1", "write spec").await.unwrap();
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (t.title.as_str(), t.state.as_str(), t.owner, t.version),
        ("write spec", "open", None, 0)
    );
    assert_eq!(s.get_task("missing").await.unwrap(), None);
}

pub async fn claim_follows_the_version<S: Store>(s: &S) {
    s.insert_task("t1", "write spec").await.unwrap();
    assert!(s.claim_task("t1", "w1", 0).await.unwrap());
    let t = s.get_task("t1").await.unwrap().unwrap();
    assert_eq!(
        (t.state.as_str(), t.owner.as_deref(), t.version),
        ("claimed", Some("w1"), 1)
    );
    assert!(!s.claim_task("t1", "w2", 0).await.unwrap());
    assert_eq!(
        s.get_task("t1").await.unwrap().unwrap().owner.as_deref(),
        Some("w1")
    );
}

pub async fn claim_of_unknown_task_is_false<S: Store>(s: &S) {
    assert!(!s.claim_task("nope", "w", 0).await.unwrap());
}

pub async fn concurrent_claims_have_one_winner<S: Store>(s: &S) {
    s.insert_task("t1", "race").await.unwrap();
    let (a, b) = tokio::join!(s.claim_task("t1", "w1", 0), s.claim_task("t1", "w2", 0));
    assert_eq!([a.unwrap(), b.unwrap()].iter().filter(|w| **w).count(), 1);
}
