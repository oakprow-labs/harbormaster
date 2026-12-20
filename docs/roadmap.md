# Roadmap

Status: draft, 2026-12-20. What comes after 0.1.0, by crate. The checklist for 0.1.0 is [plan-0.1.0.md](plan-0.1.0.md); every row below that is not built yet is a `missing` row in [PROGRESS.md](PROGRESS.md), as in rcad-kernel. Nothing here is a promise or a date. Each item that changes the data model, the wire format or the public API gets its own ADR first.

## crewlog (the storage library)

| Milestone | What | Why |
|---|---|---|
| 0.1.0 | Store trait on Turso and Postgres, MVCC opt-in, checkpoints, literal and pattern search. Built; waits for turso 0.9.0 stable and the licence pick | the base |
| 0.2.0 | Claim leases: a claim carries an expiry, the owner extends it with a heartbeat, and an expired claim can be reclaimed. `claim_task` keeps its version check | today a claim never expires, so a crashed agent holds its task for ever |
| later | Indexes, an edges table, vectors (SPEC: each gets its own ADR); a C ABI and bindings (SPEC: open question, not in 0.1.0 unless GP says) | |

Why leases first. The tools in this niche that we looked at claim tasks with a lease or a version check: agentmemory has a `leases.ts` in its source (checked on GitHub, Apache-2.0, TypeScript); agentstategraph (Rust, Apache-2.0) is reported to use compare-and-swap claims without an expiry; beads (`gastownhall/beads`, MIT, Go) was not checked for leases. We have the version check already, so leases add one column and one rule, not a new idea.

## harbormaster (the server)

| Milestone | What | Why |
|---|---|---|
| 0.1.0 | One writer queue, JSON lines over loopback TCP, scheduled checkpoints, 1 MiB line cap. Built | the base |
| 0.2.0 | The lease operations over the wire (`claim_task` with a lease, `heartbeat`, reclaim) | follows crewlog |
| 0.3.0 | Authentication (see [ADR 0016](adr/0016-authentication-proposal.md)), a client library crate so callers do not hand-write JSON lines, a shutdown signal handler | the port can leave loopback only once callers are known |
| later | Non-loopback listening, a web UI, clustering (all SPEC non-goals for 0.1.0) | |

## Releases and the turso pin
`0.1.0` of both crates waits for turso 0.9.0 to be stable and the pin to be on it ([ADR 0003](adr/0003-turso-version-pin.md), [ADR 0015](adr/0015-turso-0-8-check.md)). crewlog does not depend on harbormaster, so it could ship first; both wait for the same two things (turso stable, and GP's licence pick). Nothing is published.
