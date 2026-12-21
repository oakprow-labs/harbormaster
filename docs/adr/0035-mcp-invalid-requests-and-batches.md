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
