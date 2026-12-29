# 0051. The MCP server follows the 2026-07-28 schema

Status: accepted, 2026-12-21. Corrects ADR 0022 and ADR 0035.

## Context
`crates/mcp/tests/spec.rs` checks the binary against the published specification, revision [2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28) (read 2026-12-21), instead of against our own reading in ADR 0022. It found five deviations:

- `server/discover` and `tools/list` results had no `ttlMs` or `cacheScope`, which servers MUST include ([caching](https://modelcontextprotocol.io/specification/2026-07-28/server/utilities/caching)).
- A request without a required `_meta` field was served. The server MUST reject it with -32602 ([base protocol, `_meta`](https://modelcontextprotocol.io/specification/2026-07-28/basic#_meta)).
- A request whose id is `null`, an object or a fraction such as 1.5 got a normal result. An id MUST be a string or an integer ([requests](https://modelcontextprotocol.io/specification/2026-07-28/basic#requests)).
- `arguments` that are not an object were treated as empty, so `task_list` with `"open"` listed every task. A malformed request is a protocol error ([tools, error handling](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#error-handling)).
- `note_add` with a `task` that is not a string wrote the note without the fence of ADR 0044. Servers MUST validate all tool inputs.

## Decision
- Both cacheable results carry `ttlMs` 3600000 and `cacheScope` `public`: they change only with the binary and are the same for every caller. Legacy requests get neither field.
- A request is modern if it is `server/discover` or its `_meta` has the protocol version or the client capabilities. It must then have both. An unsupported version is reported first, since another revision may require other fields.
- A bad id gets -32600 with id null; bad `arguments` get -32602; a bad `task` is a tool error, like the other arguments. `null` for `arguments` or `task` still means absent.
- An id written `1.0` is still accepted, since JSON Schema counts it as an integer.
- Error -32022 lists only `2026-07-28` in `data.supported`, as before. The specification says the error MUST list the versions the server supports, and its example lists `2025-11-25` too ([protocol version negotiation](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning#protocol-version-negotiation)). We read that as the versions a client can put in `_meta` when it retries, because the client SHOULD pick one from the list and retry the request. This server serves the four legacy versions only after `initialize`.

ADR 0035 left open whether 2025-03-26 clients may send batches. They may: implementations MUST support receiving them ([2025-03-26 base protocol](https://modelcontextprotocol.io/specification/2025-03-26/basic#batching)), so batches stay.

## Rejected
- `ttlMs` 0: valid, but asks clients to fetch the same list again each time.
- Accepting modern requests without capabilities: no tool needs any, but the specification leaves no choice.
- Listing the four legacy versions in `data.supported` as well: closer to the specification's example, but a client that retried with one of them in `_meta` would get -32022 again.

Revisit: if a client turns out to need the legacy versions in that list to know that `initialize` works, add `LEGACY_VERSIONS` to it in `check_modern`; one line and one test change.

## Not changed
- `ping` with modern `_meta` is still answered, though that revision removed it.
- An error for a line that cannot be parsed, or whose id is not valid, has id null, as JSON-RPC 2.0 requires; the 2026-07-28 schema has the id left out instead.
- A `notifications/*` message with an id still gets a reply (ADR 0035).
- `serverInfo` is only in the `_meta` of `server/discover`. Servers SHOULD send it in every result; the tests fix its absence from `tools/call`.
- A request without `"jsonrpc":"2.0"` is served, though every message MUST follow JSON-RPC 2.0. No test covers it.
- `task_list` without a state sends `"state":null` as of this change, where USAGE.md says to leave it out. The server takes both; the line comes from the client library, and correcting it there needs no change here.

Edit (2026-12-29): the integer arguments of the tools are read the same way, so `1.0` is taken for `1`. A number written as a float is taken only up to 4294967295, because larger ones are not always read exactly.
