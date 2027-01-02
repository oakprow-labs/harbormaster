//! The one-line `.mcp.json` set-up on the four pages must be pasted as it
//! stands and must start the built `harbormaster-mcp`.

use std::net::SocketAddr;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;

const README: &str = include_str!("../../../README.md");
const USAGE: &str = include_str!("../../../docs/USAGE.md");
const RUNBOOK: &str = include_str!("../../../docs/RUNBOOK.md");
const TUNNEL: &str = include_str!("../../../docs/TUNNEL.md");

/// How long the binary may take to answer a request or to exit.
const WAIT: Duration = Duration::from_secs(20);

/// Sends one request to the running binary and reads its reply.
async fn ask(
    stdin: &mut tokio::process::ChildStdin,
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    request: &Value,
    what: &str,
) -> Value {
    let line = format!("{request}\n");
    stdin
        .write_all(line.as_bytes())
        .await
        .unwrap_or_else(|e| panic!("{what}: cannot write: {e}"));
    let reply = timeout(WAIT, lines.next_line())
        .await
        .unwrap_or_else(|_| panic!("{what}: no reply in {WAIT:?}"))
        .unwrap_or_else(|e| panic!("{what}: cannot read: {e}"))
        .unwrap_or_else(|| panic!("{what}: the binary exited before replying"));
    serde_json::from_str(&reply).unwrap_or_else(|e| panic!("{what}: bad JSON {reply}: {e}"))
}

/// Parses every line of `page` beginning `{"mcpServers"`, and for each one
/// checks the `harbormaster` entry and starts the binary with its argument.
async fn check_page(page: &str, text: &str) {
    let setups: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with(r#"{"mcpServers""#))
        .collect();
    assert!(
        !setups.is_empty(),
        "{page} has no line beginning {{\"mcpServers\""
    );

    for (index, setup) in setups.iter().enumerate() {
        let what = format!("{page} set-up {}", index + 1);
        let parsed: Value = serde_json::from_str(setup)
            .unwrap_or_else(|e| panic!("{what} is not JSON: {e}\n{setup}"));

        let entry = parsed["mcpServers"]["harbormaster"]
            .as_object()
            .unwrap_or_else(|| panic!("{what}: no harbormaster entry\n{setup}"));
        assert_eq!(
            entry.get("command").and_then(Value::as_str),
            Some("harbormaster-mcp"),
            "{what}: wrong command\n{setup}"
        );
        let args = entry
            .get("args")
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("{what}: no args array\n{setup}"));
        assert_eq!(args.len(), 1, "{what}: expected one argument\n{setup}");
        let addr = args[0]
            .as_str()
            .unwrap_or_else(|| panic!("{what}: argument is not a string\n{setup}"));
        addr.parse::<SocketAddr>()
            .unwrap_or_else(|e| panic!("{what}: {addr} is not ip:port: {e}"));

        let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster-mcp"))
            .arg(addr)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap_or_else(|e| panic!("{what}: cannot start harbormaster-mcp: {e}"));
        let mut stdin = child.stdin.take().expect("stdin");
        let mut lines = BufReader::new(child.stdout.take().expect("stdout")).lines();

        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "client-pages", "version": "1"}
            }
        });
        let reply = ask(&mut stdin, &mut lines, &initialize, &what).await;
        assert_eq!(reply["id"], 1, "{what}: initialize reply {reply}");
        assert_eq!(
            reply["result"]["serverInfo"]["name"], "harbormaster-mcp",
            "{what}: initialize reply {reply}"
        );

        let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
        let reply = ask(&mut stdin, &mut lines, &list, &what).await;
        assert_eq!(reply["id"], 2, "{what}: tools/list reply {reply}");
        let tools = reply["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("{what}: no tools array in {reply}"));
        assert!(!tools.is_empty(), "{what}: no tools listed");

        drop(stdin);
        match timeout(WAIT, child.wait()).await {
            Ok(status) => assert!(
                status.expect("wait").success(),
                "{what}: harbormaster-mcp did not exit cleanly"
            ),
            Err(_) => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                panic!("{what}: harbormaster-mcp did not exit in {WAIT:?}");
            }
        }
    }
}

#[tokio::test]
async fn the_readme_setup_starts_the_program() {
    check_page("README.md", README).await;
}

#[tokio::test]
async fn the_usage_setup_starts_the_program() {
    check_page("docs/USAGE.md", USAGE).await;
}

#[tokio::test]
async fn the_runbook_setup_starts_the_program() {
    check_page("docs/RUNBOOK.md", RUNBOOK).await;
}

#[tokio::test]
async fn the_tunnel_setup_starts_the_program() {
    check_page("docs/TUNNEL.md", TUNNEL).await;
}
