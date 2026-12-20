use std::sync::Arc;

use crewlog::{Store, connect};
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

async fn run(url: &str, addr: &str) -> Result<(), crewlog::Error> {
    let db = connect(url).await?;
    db.migrate().await?;
    let server = Server::bind(addr, WriterQueue::new(Arc::new(db))).await?;
    eprintln!("harbormaster listening on {}", server.local_addr());
    server.serve().await;
    Ok(())
}
