use crewlog::{Store, TursoStore};

async fn store() -> TursoStore {
    TursoStore::open(":memory:").await.unwrap()
}

#[tokio::test]
async fn insert_returns_increasing_ids() {
    let s = store().await;
    let a = s.insert("first").await.unwrap();
    let b = s.insert("second").await.unwrap();
    assert!(b > a);
}

#[tokio::test]
async fn claim_hands_out_oldest_unclaimed_once() {
    let s = store().await;
    s.insert("first").await.unwrap();
    s.insert("second").await.unwrap();
    let one = s.claim("w1").await.unwrap().unwrap();
    let two = s.claim("w2").await.unwrap().unwrap();
    assert_eq!(
        (one.body.as_str(), one.claimed_by.as_deref()),
        ("first", Some("w1"))
    );
    assert_eq!(
        (two.body.as_str(), two.claimed_by.as_deref()),
        ("second", Some("w2"))
    );
    assert!(s.claim("w3").await.unwrap().is_none());
}

#[tokio::test]
async fn claim_on_empty_store_is_none() {
    assert!(store().await.claim("w").await.unwrap().is_none());
}

#[tokio::test]
async fn search_finds_substrings_in_id_order() {
    let s = store().await;
    s.insert("deploy api").await.unwrap();
    s.insert("fix docs").await.unwrap();
    s.insert("deploy web").await.unwrap();
    let hits = s.search("deploy").await.unwrap();
    let bodies: Vec<_> = hits.iter().map(|e| e.body.as_str()).collect();
    assert_eq!(bodies, ["deploy api", "deploy web"]);
}

#[tokio::test]
async fn search_treats_wildcards_literally() {
    let s = store().await;
    s.insert("100% done").await.unwrap();
    s.insert("other").await.unwrap();
    assert_eq!(s.search("%").await.unwrap().len(), 1);
    assert!(s.search("zzz").await.unwrap().is_empty());
}

#[tokio::test]
async fn reopening_a_file_keeps_entries() {
    let dir = std::env::temp_dir().join(format!("crewlog-reopen-{}", std::process::id()));
    let path = dir.to_str().unwrap().to_owned();
    {
        let s = TursoStore::open(&path).await.unwrap();
        s.insert("kept").await.unwrap();
    }
    let s = TursoStore::open(&path).await.unwrap();
    assert_eq!(s.search("kept").await.unwrap().len(), 1);
    let _ = std::fs::remove_file(&path);
}
