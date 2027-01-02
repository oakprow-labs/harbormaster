use std::sync::Arc;

use crewlog::{Error, Store, connect};
use harbormaster::{Access, Server, WriterQueue};

async fn queue() -> WriterQueue {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    WriterQueue::new(Arc::new(db))
}

#[tokio::test]
async fn private_ranges_accept_their_own_cidrs_and_refuse_wider_or_outside_addresses() {
    // For each range: its CIDR, the CIDR one bit wider, and the first address
    // after the range that lies in none of the private ranges.
    let edges = [
        ("127.0.0.0/8", "126.0.0.0/7", "128.0.0.0:0"),
        ("10.0.0.0/8", "10.0.0.0/7", "11.0.0.0:0"),
        ("172.16.0.0/12", "172.0.0.0/11", "172.32.0.0:0"),
        ("192.168.0.0/16", "192.168.0.0/15", "192.169.0.0:0"),
        ("100.64.0.0/10", "100.0.0.0/9", "100.128.0.0:0"),
        ("::1/128", "::/127", "[::2]:0"),
        ("fc00::/7", "fc00::/6", "[fe00::]:0"),
        ("fe80::/10", "fe80::/9", "[fec0::]:0"),
    ];
    for (range, wider, outside) in edges {
        let access = Access::default()
            .allow(range)
            .unwrap_or_else(|e| panic!("{range} names a private range: {e}"));
        assert!(
            Access::default().allow(wider).is_err(),
            "{wider} is one bit wider than {range} and reaches public space"
        );
        let e = Server::bind_with(outside, queue().await, access)
            .await
            .map(|_| ())
            .unwrap_err();
        assert!(
            matches!(e, Error::Config(_)),
            "{outside} is outside {range}: {e:?}"
        );
    }
}
