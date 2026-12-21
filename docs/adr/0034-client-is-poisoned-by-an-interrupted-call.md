# 0034. An interrupted client call poisons the connection

Status: accepted, 2026-12-21

## Context
The protocol has no request ids: one line out, one line back. If a `Client` call is dropped after its write (a caller's `tokio::time::timeout`) or fails mid-way, the unread reply stays in the buffer and the next call takes it as its own, so every later call is one reply behind. `claim_task` and `claim_task_leased` share the reply key `claimed`, so a claim could report another claim's outcome. Found in the 0.1.0 review.

## Decision
`Client` remembers that a reply is owed. A call that finds one owed returns the new `Error::Interrupted` without writing anything. A reply the server sent as `{"error": ...}` was read in full, so it does not poison. The connection must be reopened. `Error` is `#[non_exhaustive]`, so the variant is additive.

## Rejected
- Request ids on the wire: the right long-term fix, but a protocol change, and 0.1.0 clients and servers ship together. Revisit with the wire error codes after 0.1.0.
- Draining the stale reply on the next call: the client cannot know whether the reply is still coming, or how many.
- Making the call itself cancel safe by spawning it: hides the problem and leaks tasks.

Revisit: with request ids the client could resynchronise instead of failing; the change is in `call` and the server's reply shape.

Edit (2026-12-21): a reply cut off before its newline is now `Closed` and poisons the client like any other unread reply; it was `Protocol`, or accepted if the part received was valid JSON, and the client still called itself usable. A write now succeeds only on `{"ok":true}`; any other reply without `error` was taken as success and is now `Protocol`. `list_tasks(None)` leaves `state` out, as USAGE.md says, instead of sending `null`. Found by `crates/client/tests/wire.rs`, which tests the client against a hand-written server. Rejected: documenting `null` as another spelling, since the server's tolerance of it is not promised to other servers or clients.
