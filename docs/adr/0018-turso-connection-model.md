# 0018. Turso connections: one for writes, a fresh one for each read

Status: accepted, 2026-12-21

## Context
ADR 0013 left open whether server reads can share the writer's single Turso connection. The new test `crates/harbormaster/tests/read_while_write.rs` (four writers and four readers against a real server, in plain and MVCC mode) failed on the shared connection: reads came back with `storage error: concurrent use forbidden`. So it was not safe. The periodic checkpoint ran on the same connection and had the same exposure.

## Decision
`TursoStore` keeps one connection for writes, and reads and checkpoints each open a fresh connection from the same `Database`. The writer queue still serialises writes (ADR 0002).

Rejected: a mutex around the one connection. It would be correct, but reads would wait behind every write, which loses the point of MVCC readers. Rejected: a pool of connections: more code for a read load that is small on one box (the author's own estimate; not measured).

## Consequences
Each read pays for opening a connection; not measured, and cheap for an in-process database. Revisit: if read latency matters, keep a small pool; the change is inside `TursoStore::rows`.

Edit (2026-12-21) to ADR 0013, point on shared reads: that point is resolved here, and the fix is in this change.
