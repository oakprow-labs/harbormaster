# 0035. The MCP server answers invalid requests and batches

Status: accepted, 2026-12-21

## Context
`handle_line` returned no reply whenever a message had no `id`. A JSON array (a batch), a bare number or string, and an object without `method` all fell into that, so a client that sent one waited for ever. JSON-RPC 2.0 requires a `-32600` reply to an invalid request and an array of replies to a batch. The server also offers the 2025-03-26 protocol version, and I could not confirm here whether that revision lets a client send batches. Found in the 0.1.0 review.

## Decision
- A non-object, an object without a string `method`, or an empty batch gets `-32600 invalid request` (id null, or the message's own id when it has one).
- A batch is handled in order and answered with an array of the replies; notifications add nothing, and a batch of only notifications gets no reply.

## Rejected
- Refusing batches with one error: valid for the newest revision but may break a client on the legacy version we still offer.
- Running a batch's items concurrently: they share one connection that handles one request at a time.

Not changed here: a `notifications/*` message that carries an id still gets a reply (low severity in the review).

Edit (2026-12-29): `harbormaster-mcp` reads lines of at most 1 MiB (`MAX_LINE_BYTES`, without the newline), as the server does (ADR 0013). A longer line is skipped, and it and a line that is not UTF-8 each get `-32700` with id null; the next line is served. Before, a line of any length was read whole and one that is not UTF-8 ended the program. `handle_line`, which takes a line already in memory, has no limit. Rejected (the author's own): ending the program, since the client would lose it over one line. Known limits: the reply cannot name the request, so a client that waits for its id may wait for good; and a client that writes non-ASCII text as `\uXXXX` reaches the limit with text that would fit in the server's. Revisit: if a client hits either, raise `MAX_LINE_BYTES` in `crates/mcp/src/lib.rs`.
