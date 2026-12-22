# 0022. MCP server

Status: accepted, 2026-12-21. Part of 0.3.0 (roadmap). Builds on the client library (ADR 0021). ADR 0038 and 0055 update how it connects.

## Context
Agents reach tools through MCP. GP asked for a lightweight server first for Claude Code, then other harnesses, with short tool descriptions so it costs agents little context. The MCP specification now has two eras (read on 2026-12-21 at modelcontextprotocol.io/specification/latest, versioning and stdio pages): 2025-11-25 and earlier open a session with an `initialize` handshake; 2026-07-28 has no handshake, every request carries the protocol version in `params._meta["io.modelcontextprotocol/protocolVersion"]`, results carry `"resultType": "complete"`, and servers must implement `server/discover`. A client probes a stdio server with `server/discover` and falls back to `initialize` on any other error. Which era a given harness speaks today is not something we can check from here.

## Decision
A new crate `harbormaster-mcp` (`crates/mcp`, `publish = false`, one binary `harbormaster-mcp <addr>`, or `HARBORMASTER_ADDR`), stdio transport, newline-delimited JSON-RPC, built on `harbormaster-client`, `serde_json` and tokio only. It is stateless and answers both eras:
- Legacy: `initialize` echoes the requested version if it is one of 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05, else answers 2025-11-25; `notifications/*` get no reply; `ping`, `tools/list` and `tools/call` as in those revisions.
- Modern: a request with the 2026-07-28 version in `_meta` gets `resultType: complete`; a different version in `_meta` gets error -32022 `Unsupported protocol version` with `data.supported` and `data.requested`; `server/discover` returns the supported versions, the `tools` capability and `serverInfo` in `_meta`.
- Seven tools, each with a one-line description and a flat schema: `note_add`, `note_get`, `note_search`, `task_create`, `task_claim`, `task_renew`, `task_get`. Ids for new notes and tasks are made by the server process (prefix, time, process id, counter).
- `task_claim` takes a lease (default 900 s, `ttl_seconds` overrides) and never uses the plain takeover `claim_task`: an open task is claimed with its current version; a claim whose lease has expired is taken over with `reclaim_expired`; a live claim, or one with no lease, is reported as held (a tool error the model can read). This keeps GP's open `claim_task` takeover question out of the MCP surface.
- Tool failures (a held task, a missing note, a server error) are tool results with `isError: true`; a missing, mistyped or out-of-range argument is also a tool result with `isError: true` that names the argument (the specification lists input validation errors under tool execution errors, so the model can correct itself); an unknown tool or a `tools/call` with no `name` is a JSON-RPC -32602; an unknown method is -32601; unparseable input is -32700.

Rejected: only the modern era (my own reading: harnesses written before July 2026 will still send `initialize`; I could not check any); only the legacy era (the specification calls it the earlier one and clients that probe expect `server/discover`); an official MCP SDK crate (a larger dependency tree than ten small handlers; the roadmap asks for few dependencies); tools for every wire op (more context cost per agent; pattern search and counts stay on the wire protocol); a release tool (the server has no release operation yet; an agent lets its lease lapse instead, or the owner finishes the task, and a `release_task` op would need its own ADR).

Known limit: the MCP process holds one TCP connection to the harbormaster server and does not reconnect. If the server restarts, every tool call returns an error (`io` or `the server closed the connection`) until the harness restarts the MCP process. A reconnect on `Io` or `Closed` is a small change if it proves to matter.

Not covered: Streamable HTTP, resources, prompts, `subscriptions/listen`, pagination (seven tools fit in one page), cancellation of in-flight requests (every call is one quick round trip).

Revisit: if a harness needs HTTP, add a second binary over the same `McpServer`; if the legacy era is dropped by every harness, remove `initialize` and the legacy version list (one function and one constant).

## Consequences
Dev-dependency `tokio` gains the `process` feature for the binary test, which adds `signal-hook-registry` (MIT or Apache-2.0) to `Cargo.lock`. No runtime dependency is added beyond the client's.
