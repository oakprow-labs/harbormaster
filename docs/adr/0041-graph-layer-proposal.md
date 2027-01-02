# 0041. A graph layer on the shared store (proposal)

Status: proposed, 2026-12-21 (a future enhancement, not scheduled)

## Context
GP wants agents to share structure instead of chat: blocking tasks, symbols, specs, across repositories and organisations. His first draft was a workspace of seven crates with a separate per-session `.db` merged into an orchestrator database, then promoted to Postgres, plus an openCypher compiler. The workshopped version is in [GRAPH.md](../GRAPH.md).

## Decision
Record the proposal and put it in the roadmap after cross-device sync, reliability and task listing. Build nothing now. Review points that shaped it:
- Claims and task state stay in one authoritative store, the Postgres shared tier. Per-session databases merged later cannot give safe claims.
- Kept: nodes and edges with organisation, repository and visibility (`public`, `org`, `session`); Postgres row-level security and pgvector; `BLOCKS` edges with claim-next-unblocked-task; a small MCP tool surface.
- Deferred or cut: the openCypher compiler, per-session stores, an in-memory graph library.
- To verify: recursive CTEs and vectors on the pinned Turso (an earlier spike said no; the pre.10 source suggests yes); small local embedding models over 1536-dimension hosted ones; licences of named crates (checked in GRAPH.md, all usable).

## Rejected
- Separate graph database server: another service to run, and claims would still need the shared store.
- The original multi-crate split before any phase has a user: the first phases fit in `crewlog` and `harbormaster`.
- Per-session stores merged by a daemon: see above.

Revisit: if the shared tier is not Postgres (the deployment decision on cross-device sync), the row-level security and vector parts change; edit GRAPH.md and the phase list.

Edit (2027-01-02): the owner decided that claim-next-unblocked-task comes before the shared-server work (`SRV-1` to `SRV-3`, 0.3.0), because it is useful on one machine too. It no longer waits for cross-device sync: in [plan.md](../plan.md), `GRAPH-1` depends on `LINK-3` only. It still has no release and no date, and gets its own ADR first. The rest of this ADR stands, and phases G2 to G5 stay after cross-device sync.
