use harbormaster_client::Client;
use harbormaster_mcp::{McpServer, serve};
use tokio::io::BufReader;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let Some(addr) = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("HARBORMASTER_ADDR").ok())
    else {
        eprintln!("usage: harbormaster-mcp <127.0.0.1:port>   (or set HARBORMASTER_ADDR)");
        std::process::exit(2);
    };
    if let Err(e) = run(&addr).await {
        eprintln!("harbormaster-mcp: {e}");
        std::process::exit(1);
    }
}

async fn run(addr: &str) -> Result<(), Box<dyn std::error::Error>> {
    let addr = addr.parse()?;
    let client = Client::connect(addr).await?;
    serve(
        McpServer::new(client),
        BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
    )
    .await?;
    Ok(())
}
