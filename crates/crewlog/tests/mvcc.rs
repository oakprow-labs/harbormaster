mod common;

use crewlog::{Error, Store, TursoStore};

struct Scratch(String);

impl Scratch {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewlog-mvcc-{tag}-{}", std::process::id()));
        Self(path.to_str().unwrap().to_owned())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-log"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.0));
        }
    }
}

async fn store(tag: &str) -> (Scratch, TursoStore) {
    let file = Scratch::new(tag);
    let s = TursoStore::open_mvcc(&file.0).await.unwrap();
    s.migrate().await.unwrap();
    (file, s)
}

macro_rules! contract {
    ($($name:ident),* $(,)?) => {$(
        #[tokio::test]
        async fn $name() {
            let (_file, s) = store(stringify!($name)).await;
            common::$name(&s).await;
        }
    )*};
}

contract!(
    migrate_twice_is_harmless,
    duplicate_note_insert_keeps_one,
    get_note_round_trips,
    search_finds_keyword_oldest_first,
    new_task_is_open_and_unowned,
    claim_follows_the_version,
    claim_of_unknown_task_is_false,
    a_leased_claim_sets_the_expiry,
    a_plain_claim_has_no_lease,
    a_plain_claim_clears_an_earlier_lease,
    renew_lease_extends_only_the_owners_live_lease,
    a_lease_expires_exactly_at_its_end,
    an_open_task_cannot_be_reclaimed,
    concurrent_claims_have_one_winner,
    keyword_search_is_literal,
    keyword_search_ignores_case,
    pattern_search_uses_like_wildcards,
    pattern_search_can_escape_with_backslash,
);

#[tokio::test]
async fn mvcc_database_reopens_in_mvcc_mode() {
    let file = Scratch::new("reopen");
    {
        let s = TursoStore::open_mvcc(&file.0).await.unwrap();
        s.migrate().await.unwrap();
        s.insert_task("t1", "first").await.unwrap();
    }
    let s = TursoStore::open_mvcc(&file.0).await.unwrap();
    assert_eq!(s.get_task("t1").await.unwrap().unwrap().title, "first");
}

#[tokio::test]
async fn mvcc_in_memory_is_unsupported() {
    assert!(matches!(
        TursoStore::open_mvcc(":memory:").await,
        Err(Error::Unsupported(_))
    ));
}

#[tokio::test]
async fn plain_wal_database_is_not_switched_to_mvcc() {
    let file = Scratch::new("noswitch");
    {
        let s = TursoStore::open(&file.0).await.unwrap();
        s.migrate().await.unwrap();
    }
    assert!(matches!(
        TursoStore::open_mvcc(&file.0).await,
        Err(Error::Config(_))
    ));
}
