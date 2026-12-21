# 0050. The MCP server follows the 2026-07-28 schema

Status: accepted, 2026-12-21. Corrects ADR 0022 and ADR 0035.

## Context
`crates/mcp/tests/spec.rs` checks the binary against the published specification, revision [2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28) (read 2026-12-21), instead of against our own reading in ADR 0022. It found five deviations:

- `server/discover` and `tools/list` results had no `ttlMs` or `cacheScope`, which servers MUST include ([caching](https://modelcontextprotocol.io/specification/2026-07-28/server/utilities/caching)).
- A request without a required `_meta` field was served. The server MUST reject it with -32602 ([base protocol, `_meta`](https://modelcontextprotocol.io/specification/2026-07-28/basic#_meta)).
- A request whose id is `null` or an object got a normal result. An id MUST be a string or an integer.
- `arguments` that are not an object were treated as empty, so `task_list` with `"open"` listed every task. A malformed request is a protocol error ([tools, error handling](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#error-handling)).
- `note_add` with a `task` that is not a string wrote the note without the fence of ADR 0044. Servers MUST validate all tool inputs.

## Decision
- Both cacheable results carry `ttlMs` 3600000 and `cacheScope` `public`: they change only with the binary and are the same for every caller. Legacy requests get neither field.
- A request is modern if it is `server/discover` or its `_meta` has the protocol version or the client capabilities. It must then have both. An unsupported version is reported first, since another revision may require other fields.
- A bad id gets -32600 with id null; bad `arguments` get -32602; a bad `task` is a tool error, like the other arguments. `null` for `arguments` or `task` still means absent.

ADR 0035 left open whether 2025-03-26 clients may send batches. They may: implementations MUST support receiving them ([2025-03-26 base protocol](https://modelcontextprotocol.io/specification/2025-03-26/basic#batching)), so batches stay.

## Rejected
- `ttlMs` 0: valid, but asks clients to fetch the same list again each time.
- Accepting modern requests without capabilities: no tool needs any, but the specification leaves no choice.

## Not changed
- `ping` with modern `_meta` is still answered, though that revision removed it.
- A parse error has id null, as JSON-RPC 2.0 requires; the 2026-07-28 schema has the id left out instead.
- A `notifications/*` message with an id still gets a reply (ADR 0035).
- `task_list` without a state sends `"state":null`, where USAGE.md says to leave it out. The server takes both; the line comes from the client library.
