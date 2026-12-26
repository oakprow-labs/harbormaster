# 0007. Turso checkpoints

Status: accepted, 2026-12-20

## Context
ADR 0002 (point 4) requires regular TRUNCATE checkpoints because the plain WAL grew to 114 MB against a 696 KB database in a 5-minute soak.

## Decision
- `TursoStore::checkpoint()` runs `PRAGMA wal_checkpoint(TRUNCATE)` through the same bounded retry as every other call. Tested on turso 0.9.0-pre.10: 500 notes grow the WAL past 50 KB and one checkpoint leaves it at exactly 0 bytes with all data intact.
- `TursoStore::checkpoint_every(&Arc<Self>, interval)` runs it on a timer and returns a `CheckpointTask`; dropping the handle stops it, and it holds only a weak reference, so it ends when the store does. Failures are ignored and retried on the next tick. Rejected: a thread owned by the store (needs shutdown handling), and a timeout around the checkpoint (ADR 0002, point 5).
- The server chooses the interval; 60 s is the proposed default.

## Consequences
tokio's `rt` feature joins `time` as a normal dependency. Revisit: if a failed checkpoint must be reported, return errors through a callback or a channel instead of ignoring them.

Edit (2026-12-26): a checkpoint now takes its turn alone before each attempt. On plain WAL it waits up to 5 seconds per attempt for the writes in progress; in MVCC mode it only tries. The limit is on that wait only, and is not a timeout around the checkpoint itself. Dropping the `checkpoint()` future ends the wait, but a checkpoint that Turso has begun usually runs to its end.
