# 0078. A task with a brief goes only to a client that shows it

Status: proposed, 2026-12-23.

## Context
- A task can carry a brief, its written instructions ([ADR 0071](0071-create-a-task-with-its-brief.md)). A client from before briefs reads the task, drops the field it does not know, claims, and starts its worker from the title alone ([`claim` in `harbormaster-mcp` `0.2.0-alpha.1`](https://github.com/oakprow-labs/harbormaster/blob/v0.2.0-alpha.1/crates/mcp/src/lib.rs#L494-L516)).
- Such a client can still be running after an upgrade: `harbormaster-mcp` connects again by itself ([ADR 0038](0038-mcp-reconnects.md)).
- The same code tells a session whose claim came second to "try again". That sends every session back to the same task.

## Decision
- The two requests that hand out a task, `claim_task` (also under its name `claim_task_leased`) and `reclaim_expired`, take an optional `shows_brief`. With `true` the client says that it shows the brief to whoever does the work. `false`, `null` and left out mean the same.
- Without it, a task that has a brief is refused, whatever its state: `{"error":"t1 has a brief that this client cannot show; upgrade harbormaster-mcp","code":"brief_not_shown"}` ([ADR 0060](0060-refusal-codes-and-portable-text.md)). Nothing changes and the connection stays open. A task without a brief is handed out as before.
- The server checks this by reading the task before the claim. A brief never changes (ADR 0071), so nothing can slip in between. If there is no such task, the answer is `false` and the claim is not tried, because a task made at that moment could have a brief.
- In the client library, `show_briefs()` makes the claims and takeovers of that connection send the field. A program that does not call it is refused, like an old one.
- The MCP tool `task_claim` sends the field, and its reply now also has `title`, `repo` and `brief`, null when the task has none. A worker gets its instructions with the claim.
- A session whose claim came second is told: "t1 was claimed by someone else first; list the open tasks again and pick another one at random".

## Rejected
- `shows_brief` always sent by the client library: a program that never looks at `brief` would then claim without showing it.
- A new argument on the claim methods of the library: it breaks every caller.
- A new claim request beside the old ones: more to keep, for the same check.
- `false` instead of an error: an older `harbormaster-mcp` tells its session to try again, for ever.
- Handing out the task with a warning in the reply: an older client does not read it.
- The check in `crewlog`: whoever calls the store in Rust has the whole `Task`, brief included, and every `Store` would have to change.

## Consequences
- A newer client works with an older server. That server ignores the field ([ADR 0076](0076-create-task-refuses-unknown-fields.md)) and has no briefs.
- An older client can still read a task that has a brief, and renew, finish or release a claim it holds.
- The server believes the client. A program that sends `true` and shows nothing is not caught.
- `WriterQueue` in Rust hands out any task, as before.
- A claim without the field costs one more read. On an id that does not exist it is now always `false`; before, a `ttl` over the limit or an `owner` with U+0000 was an error there too.
- A takeover by a `0.1.0-alpha.1` client gets another error, "missing field `version`", as for every task since [ADR 0052](0052-only-an-open-task-can-be-claimed.md).

Tests: `harbormaster/tests/server.rs`, with the lines both alphas send; `client/tests/wire.rs` and `client/tests/client.rs`; `mcp/tests/spec.rs` and `mcp/tests/mcp.rs`.

Revisit: the server's own reply to a claim could carry the brief, so that a program needs no `get_task`. Adding it breaks nobody.

Edit (2026-12-24): the consequence about an id that does not exist says "always `false`". A negative `ttl` is still an error there, because the server checks it before it looks for the task. What became `false` is a `ttl` over the limit and an `owner` with U+0000.
