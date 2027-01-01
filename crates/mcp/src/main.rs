use harbormaster_mcp::{McpServer, serve};
use tokio::io::BufReader;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // `args` would panic on an argument that is not UTF-8, and quote it.
    let Some(addr) = std::env::args_os()
        .nth(1)
        .map(|arg| arg.to_string_lossy().into_owned())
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
    serve(
        McpServer::connect_lazy(addr),
        BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
    )
    .await?;
    Ok(())
}
