# 0049. Lease replies say when the lease ends

Status: proposed, 2026-12-21. Since ADR 0056 a granted `claim_task` reply carries `lease_until` too.

## Context
A worker that claimed or renewed a task had to call `get_task` to learn when its lease ends.

## Decision
- A granted `claim_task_leased`, `renew_lease` or `reclaim_expired` reply carries `lease_until` (Unix seconds, server clock). A refused one is unchanged.
- The server computes it as `now.saturating_add(ttl)` from the same `now` and `ttl` it hands the store, which is what both backends write. `Store` does not change.
- The MCP tools `task_claim` and `task_renew` return `lease_until`.
- `harbormaster-client` keeps its `bool` methods and adds `claim_task_leased_until`, `renew_lease_until` and `reclaim_expired_until`, which return a `Lease { granted, lease_until }`.

## Rejected
- Changing the `bool` methods to return the lease: it breaks the public Rust API.
- Having `Store` return the written value: it breaks every `Store` implementor.
- Reading the task after the write: a second query that can see a later change.

## Consequences
The wire change only adds a field. Against an older server `lease_until` is `None`, or `null` from the MCP tools. A backend that ever stored something other than `now + ttl` would have to return the value from `Store` instead.
