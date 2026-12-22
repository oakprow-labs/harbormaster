# 0021. Client library

Status: accepted (provisional crate name), 2026-12-21. Part of 0.3.0 (roadmap); the MCP server builds on it. ADR 0056 removes `claim_task` from the client.

## Context
The only interface is newline-delimited JSON over loopback TCP. Every caller hand-writes JSON lines and parses replies. The MCP server (next) and any Rust agent need one tested implementation of that protocol.

## Decision
A new crate `harbormaster-client` (`crates/client`, `publish = false`), async on tokio, with only `serde`, `serde_json` and tokio's `net` and `io-util` as dependencies. It does not depend on `crewlog` or `harbormaster`, so it pulls in no database code; those two are dev-dependencies for the tests, which run against the real server on `127.0.0.1:0`.
- `Client::connect(addr)` opens one connection; one request is in flight at a time (`&mut self`), matching the server's one-reply-per-line protocol.
- One method per op: `insert_note`, `get_note`, `count_notes`, `search_notes`, `search_notes_pattern`, `insert_task`, `get_task`, `claim_task`, `claim_task_leased`, `renew_lease`, `reclaim_expired`. The client never sends `now`; the server stamps it (ADR 0019).
- Its own `Note` and `Task` types, `#[non_exhaustive]`, with the same fields as the wire format. Rejected: re-exporting `crewlog`'s types, which would make every client depend on Turso and sqlx.
- Notes are append-only and idempotent on the server (`ON CONFLICT (id) DO NOTHING`, SPEC and ADR 0005): inserting a note whose id exists returns success and keeps the first note. The client passes that through; a test pins it. My first draft of the tests assumed a duplicate would be an error; the SPEC says otherwise, so the assumption was wrong, not the server.
- `Error` is `#[non_exhaustive]`: `Io`, `Server(String)` (the server's `{"error": ...}` reply; the connection stays usable), `Protocol(String)` (a reply that is not the expected JSON) and `Closed` (the server closed the connection).

The crate name is provisional; it is not published and the name only matters inside the workspace. Rejected for now: a blocking client (the MCP server is async; a blocking wrapper can be added later without breaking this one), connection pooling and request pipelining (the server answers lines in order, so pipelining is possible later; nothing needs it yet).

Revisit: if GP wants another name or a crates.io release, rename the directory and `name` (one manifest and the workspace member line); a release also needs its own licence and dependency check.
