# 0018. Turso connections: one for writes, a fresh one for each read

Status: accepted, 2026-12-21

## Context
ADR 0013 left open whether server reads can share the writer's single Turso connection. The new test `crates/harbormaster/tests/read_while_write.rs` (four writers and four readers against a real server, in plain and MVCC mode) failed on the shared connection: reads came back with `storage error: concurrent use forbidden`. So it was not safe. The periodic checkpoint ran on the same connection and had the same exposure.

## Decision
`TursoStore` keeps one connection for writes, and reads and checkpoints each open a fresh connection from the same `Database`. The writer queue still serialises writes (ADR 0002).

Rejected: a mutex around the one connection. It would be correct, but reads would wait behind every write, which loses the point of MVCC readers. Rejected: a pool of connections: more code for a read load that is small on one box (the author's own estimate; not measured).

## Consequences
Each read pays for opening a connection; not measured, and cheap for an in-process database. Revisit: if read latency matters, keep a small pool; the change is inside `TursoStore::rows`.

Resolves the open point in ADR 0013.

Writes still share one connection, so callers must serialise them, as the server's `WriterQueue` does. An embedder that calls `insert_note` or `claim_task` from two tasks on one store gets the same `concurrent use forbidden` error, and the retry loop does not retry it (it retries only `Busy` and `BusySnapshot`).

Sources: the error comes from `turso_sdk_kit` 0.9.0-pre.10, `src/lib.rs` line 100 (`TursoError::Misuse("concurrent use forbidden")`), in the crate on [crates.io](https://crates.io/crates/turso_sdk_kit/0.9.0-pre.10); our reproduction is `crates/harbormaster/tests/read_while_write.rs`.

Edit (2026-12-25): a read that grows with the board (a search, a list, a count, a snapshot) still has a connection of its own, and now also runs on a thread of the store's own ([ADR 0089](0089-long-reads-on-their-own-threads.md)). Reads by id run as described here.

Edit (2026-12-26): the connections are as described here. A private read-write lock now lets a checkpoint take turns with the writes, and in MVCC mode with the reads. Writes share their side of it, so it does not serialise them: callers must still do that.
