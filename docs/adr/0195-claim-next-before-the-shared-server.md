# 195. Claiming the next ready task comes before the shared server

Status: accepted, 2027-01-02.

## Context
[ADR 0041](0041-graph-layer-proposal.md) put the graph layer after cross-device sync, and `GRAPH-1` in [plan.md](../plan.md) waited for the shared server (`SRV-3`). Links between tasks, which it builds on, are already built. Claiming the next ready task is useful on one machine too.

## Decision
The owner decided that `GRAPH-1`, "Claim the next task that is ready", comes before the shared-server work (`SRV-1` to `SRV-3`, 0.3.0). It depends on `LINK-3` only. It has no release and no date, and gets its own ADR first. Phases G2 to G5 of [GRAPH.md](../GRAPH.md) stay after cross-device sync.

## Rejected
- Leaving it after the shared server.

## Consequences
- The 0.3.0 items now come after it in the order of the plan. None of them depends on it.
- Its design ADR has to settle how claims work on a one-machine board, which may be on Turso; [GRAPH.md](../GRAPH.md) assumes the Postgres shared tier.
- Where ADR 0133 says it depends on the shared server, this replaces it.
- Revisit: if its design turns out to need the shared server; add `SRV-3` back to what `GRAPH-1` depends on in `docs/plan.md`, with the owner's OK. It is cheap to reverse: only documents change.
