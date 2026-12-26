# 0030. A blocked WAL checkpoint is reported as Busy

Status: accepted, 2026-12-21

## Context
In plain WAL mode, turso answers `PRAGMA wal_checkpoint(TRUNCATE)` with a result row whose first column is 1 when a writer blocked the checkpoint, and returns Ok. `TursoStore::checkpoint()` drained the rows and ignored them, so a checkpoint that did nothing reported success and its bounded retry never ran. Found in the 0.1.0 review; a test with a lock holder reproduced it on `=0.9.0-pre.10`.

## Decision
`checkpoint()` reads the first row and, when column 0 is 1, fails inside the retry closure with `turso::Error::Busy`. It retries like a blocked write and ends as `Error::Busy { attempts: 8 }`. The background loop still ignores the error and tries again next interval.

## Rejected
- Leaving the row unread and documenting that `checkpoint()` is best effort: callers such as the README's checkpoint-before-upgrade advice need to know that it ran.
- Failing at once without retries: a short writer lock is normal and the retry covers it.

Revisit: if a later turso returns an error for a blocked checkpoint, the row check becomes dead code and can be removed (one `if` in `checkpoint()`).

Edit (2026-12-26): writes of the same store no longer block a checkpoint on plain WAL; it waits for them. The blocked row and `Error::Busy { attempts: 8 }` remain for a long read, for another program or store on the file, and for a checkpoint that waits 5 seconds in each attempt. In MVCC mode work of the same store can still make it fail.
