# 0038. The MCP server reconnects when its connection is lost

Status: accepted, 2026-12-21. ADR 0055 adds time limits and starts without a server.

## Context
After ADR 0034 a `Client` whose call was dropped or failed is unusable for good, and `harbormaster-mcp` held one `Client` for the life of the process. One lost connection (a server restart, a timeout in the harness) would have failed every later tool call until the MCP process was restarted. This blocks use from long-lived agent sessions.

## Decision
- `McpServer::connect(addr)` remembers the address. Before each tool call it checks `Client::is_usable()` (new, additive) and opens a fresh connection when the old one is not. The binary uses `connect`. If the server is unreachable the tool call fails with "cannot reach harbormaster at ...", and the MCP server keeps answering; the next call tries again.
- The call that hit the lost connection is not retried: it may have been applied before the connection dropped, and a second `note_add` or claim would repeat it. The model sees the error and decides.
- `McpServer::new(client)` stays for callers that bring their own connection; it cannot reconnect.

## Rejected
- Retrying the failed call once: unsafe for writes without request ids (ADR 0034).
- Reconnecting inside `Client`: the client cannot tell whether the lost call was applied, and callers should see that.
