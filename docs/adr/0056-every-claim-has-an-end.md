# 0056. Every claim has an end

Status: accepted, 2026-12-22. GP: "have every claim expire by default." GP chose 8 hours as the longest a claim may last. Updates ADR 0019, 0021, 0049 and 0052.

## Context
`claim_task` made a claim with no end, and since ADR 0052 nobody else can take a held task. A session that claimed that way and crashed kept its task until someone released it by hand. Only the MCP server always asked for a lease.

## Decision
- On the wire, `claim_task` takes an optional `ttl`. Without one the claim lasts 900 seconds (`crewlog::DEFAULT_LEASE_SECS`), the MCP server's default; a test holds the two equal. A granted reply carries `lease_until`. `claim_task_leased` is now a second name for the same request.
- `claim_task` is removed from `Store`, `WriterQueue` and the client library. `claim_task_leased` is the only way to claim in Rust, and it needs a length.
- A claim, a renewal or a takeover may last at most 28,800 seconds, 8 hours (`crewlog::MAX_LEASE_SECS`). A longer one is an error and changes nothing. It covers an overnight run, a crashed agent blocks a task for one night at most, and it catches 900 seconds written in milliseconds. An owner can still renew without end. GP chose it on 2026-12-22; 7 days was the earlier proposal.
- A `ttl` of 0 is allowed, as before, and ends at once. The server refuses a negative one, as before.
- Claims already stored without a lease are left alone. Only their owner's `release_task` or `finish_task` frees them.

## Rejected
- A way to ask for a claim with no end. Longer work passes a longer `ttl` or renews. A switch can be added later without breaking anyone.
- Keeping `claim_task` in Rust with the default inside. Old code would compile and quietly get a claim that ends. In `Store` it would also need a clock, which ADR 0019 keeps out.
- Having the new client send `claim_task`. A `0.1.0-alpha.1` server ignores its `ttl` and makes a claim with no end.
- Removing `claim_task` from the wire. Old callers would fail at once, and GP asked for a default.
- 7 days, the earlier proposal: it covers a weekend, but a crashed agent could block a task for a week.
- No longest lease, or refusing only a `ttl` too large to add to the clock. Both allow an end so far away that it never comes.
- Giving old claims an end in `migrate`, or letting anyone take them. No row says when it was claimed, so work in progress could be taken.

## Consequences
- Breaking in Rust: a caller of `claim_task` gets a compile error and must name a length. Another implementation of `Store` drops the method.
- Breaking on the wire: a `0.1.0-alpha.1` client that sends `claim_task` holds the task for 900 seconds, not for ever. From that second another session may take the task over and a `finish_task` is refused. It cannot renew either (ADR 0052), so it should send `claim_task_leased` with a `ttl` that covers the job. A `ttl` over 8 hours, accepted before, is now an error.
- A claim with no end, or one too far away to matter, can still come from: a row stored by an older version, an older server or `crewlog` on the same database, a wrong clock on the server or in a program that embeds the store, another implementation of `Store`, or SQL written by hand.
- No migration, and an upgrade changes no row. The runbook says how to find the old claims.
- Revisit: if 8 hours is too short, raise `MAX_LEASE_SECS`; that breaks nobody. Lowering it would.
