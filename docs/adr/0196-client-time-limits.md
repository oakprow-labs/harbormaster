# 0196. A client can limit the time for connecting and for each call

Status: proposed, 2026-12-31. Reverses one rejection of [ADR 0055](0055-mcp-without-a-server.md) and adds to [ADR 0034](0034-client-is-poisoned-by-an-interrupted-call.md).

## Context
`harbormaster-client` waited without end for a server that is silent. A caller could put a timeout around each call, but had to do so everywhere, and had to know by itself that a write may have gone through.

## Decision
- `Client::connect_with_limit(addr, Option<Duration>)` limits connecting, and `Client::set_call_limit(Option<Duration>)` each later call, from sending its request until its whole reply is read. `Client::connect` is as before, and there is no limit unless one is set.
- Over a limit, the error is `Error::TimedOut { limit, may_have_changed }`. `may_have_changed` is false for connecting, because nothing was sent, and true for every call, because its request may have reached the server. The text of the error says the same.
- A call that ran over leaves the client unusable, as in ADR 0034, because its reply may still come. Nothing is sent again.

## Rejected
- A default limit. It would end healthy calls of existing callers, which ADR 0055 and [ADR 0064](0064-client-reply-limit.md) rejected.
- A limit on the silence between two pieces of a reply. A long list on a slow link would never be cut off, but the server is also silent while it reads the list, and one that sends a byte now and then would hold the caller for ever. The author's own.
- `may_have_changed` false for a call that only reads. A caller knows which call it made. The author's own.
- An error variant for each kind of timeout. The author's own.
- Connecting again and repeating the request inside the client. A write could then happen twice.

## Consequences
- A limit that is too short ends a healthy call, such as a long list or a write that waits for others. The caller has to choose it, and can change it between calls.
- A caller that wants one limit over several calls still puts its own timeout around them, as `harbormaster-mcp`, the dashboard and the waker do.
- A limit needs a tokio runtime with timers. Without a limit none are needed, as before.
- Tests: `crates/client/tests/time_limits.rs`, on a clock that the tests move.
- Revisit: if long lists over slow links are cut off in practice, a limit on silence can be added beside this one, in `call`.
