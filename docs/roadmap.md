# Roadmap

Status: draft, 2026-12-20. harbormaster is a local coordination board for agent swarms, not long-term memory. What comes after 0.1.0, by crate. The checklist for 0.1.0 is [plan-0.1.0.md](plan-0.1.0.md); every milestone from 0.2.0 to 1.0.0 is a `missing` row in [PROGRESS.md](PROGRESS.md), as in rcad-kernel. Everything marked tentative is a guess made from the SPEC's open items; the order and the numbers may change. 0.1.0 is the current release. Nothing here is a promise or a date. Each item that changes the data model, the wire format or the public API gets its own ADR first.

## crewlog (the storage library)

| Milestone | What | Why |
|---|---|---|
| 0.1.0 | Store trait on Turso and Postgres, MVCC opt-in, checkpoints, literal and pattern search. Built; waits for turso 0.9.0 stable (the licence is set, ADR 0020) | the base |
| 0.2.0 (built, [ADR 0019](adr/0019-claim-leases.md)) | Claim leases: a claim carries an expiry, the owner extends it by renewing it, and an expired claim can be reclaimed. `claim_task` keeps its version check | today a claim never expires, so a crashed agent holds its task for ever |
| 0.5.0 (tentative) | Indexes and an edges table | SPEC: each changes the data model, so each gets its own ADR first |
| 0.6.0 (tentative) | Vector search | same; its own ADR, and a licence check on any model or crate |
| 0.7.0 (tentative) | A C ABI and bindings | SPEC open question; not before GP says |
| 0.9.0 (tentative) | Release candidate for 1.0.0: API freeze, error and option shapes reviewed, docs complete | the public API must stay stable from 1.0.0 |
| 1.0.0 | Stable API, published when GP decides | GP's call; nothing is published until then |

Why leases first. One tool in this niche has leases: agentmemory has a `leases.ts` in its source (checked on GitHub, Apache-2.0, TypeScript); we did not check other tools for leases. We have the version check already, so leases add one column and one rule, not a new idea.

## harbormaster (the server)

| Milestone | What | Why |
|---|---|---|
| 0.1.0 | One writer queue, JSON lines over loopback TCP, scheduled checkpoints, 1 MiB line cap. Built | the base |
| 0.2.0 (built) | The lease operations over the wire (`claim_task` with a lease, `renew_lease`, reclaim) | follows crewlog |
| 0.3.0 | A lightweight MCP server over the existing operations (a handful of tools: write and search notes, create, claim and release tasks; few dependencies; short tool descriptions so it costs agents little context), tested first with Claude Code and then other harnesses. Then a small Claude Code skill that tells agents when to claim and when to write notes, using the MCP tools. A client library crate so callers do not hand-write JSON lines | MCP first, skill second; leases come before both because crashed agents are the common case in a swarm |
| 0.4.0 | Authentication (see [ADR 0016](adr/0016-authentication-proposal.md)), a shutdown signal handler | the port can leave loopback only once callers are known; outside users are not the first need |
| 0.8.0 (tentative) | Non-loopback listening, which needs authentication from 0.4.0 | SPEC non-goal for 0.1.0 |
| 0.9.0 (tentative) | The same API freeze and review as crewlog's | one release train |
| 1.0.0 | Stable wire format and API | GP's call |
| after 1.0.0 | A web UI, clustering (SPEC non-goals); only if there is a need | not planned, no row |

## Releases and the turso pin
One release train: both crates are tagged with the same milestone. Both crates keep their own version numbers ([ADR 0017](adr/0017-turso-0-9-policy.md)). `0.1.0` of both crates waits for turso 0.9.0 to be stable and the pin to be on it ([ADR 0003](adr/0003-turso-version-pin.md), [ADR 0015](adr/0015-turso-0-8-check.md)). crewlog does not depend on harbormaster, so it could ship first; both wait for the same two things (turso stable, and GP's licence pick). Nothing is published.
