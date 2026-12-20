# Roadmap

Status: draft, 2026-12-20. harbormaster is a local coordination board for agent swarms, not long-term memory. What comes after 0.1.0, by crate. The checklist for 0.1.0 is [plan-0.1.0.md](plan-0.1.0.md); the 0.2.0, 0.3.0 and 0.4.0 items are `missing` rows in [PROGRESS.md](PROGRESS.md), as in rcad-kernel; the items under "later" are ideas and have no row until a milestone takes them. Nothing here is a promise or a date. Each item that changes the data model, the wire format or the public API gets its own ADR first.

## crewlog (the storage library)

| Milestone | What | Why |
|---|---|---|
| 0.1.0 | Store trait on Turso and Postgres, MVCC opt-in, checkpoints, literal and pattern search. Built; waits for turso 0.9.0 stable and the licence pick | the base |
| 0.2.0 | Claim leases: a claim carries an expiry, the owner extends it with a heartbeat, and an expired claim can be reclaimed. `claim_task` keeps its version check | today a claim never expires, so a crashed agent holds its task for ever |
| later | Indexes, an edges table, vectors (SPEC: each gets its own ADR); a C ABI and bindings (SPEC: open question, not in 0.1.0 unless GP says) | |

Why leases first. One tool in this niche has leases: agentmemory has a `leases.ts` in its source (checked on GitHub, Apache-2.0, TypeScript); we did not check other tools for leases. We have the version check already, so leases add one column and one rule, not a new idea.

## harbormaster (the server)

| Milestone | What | Why |
|---|---|---|
| 0.1.0 | One writer queue, JSON lines over loopback TCP, scheduled checkpoints, 1 MiB line cap. Built | the base |
| 0.2.0 | The lease operations over the wire (`claim_task` with a lease, `heartbeat`, reclaim) | follows crewlog |
| 0.3.0 | A lightweight MCP server over the existing operations (a handful of tools: write and search notes, create, claim and release tasks; few dependencies; short tool descriptions so it costs agents little context), tested first with Claude Code and then other harnesses. Then a small Claude Code skill that tells agents when to claim and when to write notes, using the MCP tools. A client library crate so callers do not hand-write JSON lines | MCP first, skill second; leases come before both because crashed agents are the common case in a swarm |
| 0.4.0 | Authentication (see [ADR 0016](adr/0016-authentication-proposal.md)), a shutdown signal handler | the port can leave loopback only once callers are known; outside users are not the first need |
| later | Non-loopback listening, a web UI, clustering (all SPEC non-goals for 0.1.0) | |

## Releases and the turso pin
Both crates keep their own version numbers ([ADR 0017](adr/0017-turso-0-9-policy.md)). `0.1.0` of both crates waits for turso 0.9.0 to be stable and the pin to be on it ([ADR 0003](adr/0003-turso-version-pin.md), [ADR 0015](adr/0015-turso-0-8-check.md)). crewlog does not depend on harbormaster, so it could ship first; both wait for the same two things (turso stable, and GP's licence pick). Nothing is published.
