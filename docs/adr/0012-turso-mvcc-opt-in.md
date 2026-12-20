# 0012. Turso MVCC opt-in

Status: accepted, 2026-12-20 (implements the opt-in named in ADR 0002)

## Context
Turso's plain WAL mode is the default (ADR 0002). MVCC lets writers proceed concurrently and conflict at commit instead of queueing, but it is a different on-disk journal, and Turso sets it per database.

## Decision
- `TursoStore::open_mvcc(path)`, or `turso://path?mvcc` through `connect`, creates the database with `PRAGMA journal_mode = 'mvcc'` and opens it in that mode on later runs.
- The mode is chosen once, at creation, and never switched. Opening an existing non-empty file that is not in MVCC mode returns `Error::Config`; the store does not convert it. Rejected: switching modes on open, which risks a half-converted file.
- `:memory:` with MVCC returns `Error::Unsupported`: MVCC needs a file, and nothing in 0.1.0 needs it in memory.
- Conflicts reuse the existing retry: only `Busy` and `BusySnapshot` are retried, bounded, with backoff. Every store operation is a single statement, so a retry re-runs the whole statement; the store never retries a `COMMIT` after a conflict and has no explicit transactions to roll back. Any later multi-statement operation must roll back and start again.

## Consequences
The shared contract tests (including concurrent claims with one winner) pass on the MVCC store as well as plain WAL. The checkpoint loop is unchanged. Revisit: if MVCC leaves plain WAL as the default only because it is still experimental, make it the default once turso 0.9 is stable and measured under load.
