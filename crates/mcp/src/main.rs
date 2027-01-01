use std::io::Write;

use harbormaster_mcp::{McpServer, serve};
use tokio::io::BufReader;

const USAGE: &str = "usage: harbormaster-mcp <127.0.0.1:port>   (or set HARBORMASTER_ADDR)
       harbormaster-mcp --version
       harbormaster-mcp --help";

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut arguments = std::env::args().skip(1);
    let argument = arguments.next();
    let alone = arguments.next().is_none();
    match argument.as_deref() {
        Some("--version") if alone => {
            return print(concat!("harbormaster-mcp ", env!("CARGO_PKG_VERSION")));
        }
        Some("--help") if alone => return print(USAGE),
        _ => {}
    }
    let Some(addr) = argument.or_else(|| std::env::var("HARBORMASTER_ADDR").ok()) else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    if let Err(e) = run(&addr).await {
        eprintln!("harbormaster-mcp: {e}");
        std::process::exit(1);
    }
}

/// To standard output. A reader that has gone, as `head` does, is no failure.
fn print(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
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
