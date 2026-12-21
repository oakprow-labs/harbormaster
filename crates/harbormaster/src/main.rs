use std::sync::Arc;

use std::time::Duration;

use crewlog::{Db, Store, connect};
use harbormaster::{Server, WriterQueue};

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(url), Some(addr)) = (args.next(), args.next()) else {
        eprintln!("usage: harbormaster <database-url> <127.0.0.1:port>");
        std::process::exit(2);
    };
    if let Err(e) = run(&url, &addr).await {
        eprintln!("harbormaster: {e}");
        std::process::exit(1);
    }
}

fn checkpoint_interval() -> Duration {
    let secs = std::env::var("HARBORMASTER_CHECKPOINT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|s| *s > 0)
        .unwrap_or(60);
    Duration::from_secs(secs)
}

async fn run(url: &str, addr: &str) -> Result<(), crewlog::Error> {
    let db = Arc::new(connect(url).await?);
    db.migrate().await?;
    let _checkpoints = Db::checkpoint_every(&db, checkpoint_interval());
    let server = Server::bind(addr, WriterQueue::new(db)).await?;
    eprintln!("harbormaster listening on {}", server.local_addr());
    server.serve().await;
    Err(crewlog::Error::Backend("the writer task stopped".into()))
}
