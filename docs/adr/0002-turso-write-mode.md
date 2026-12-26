# 0002. Turso write mode

Status: accepted, 2026-12-20

## Context
A Turso stress test (plain and MVCC correct at 10-200 workers, bursts, a soak and 120 SIGKILLs per mode) showed both modes stay correct but have sharp edges. Power-loss testing is deferred.

## Decision
1. Plain WAL mode by default. MVCC is opt-in, set once when the database is created, never switched on a live database.
2. Retries are a bounded loop with backoff; past the cap the caller gets a clear error.
3. Retryable errors are matched by type, not text: Busy and BusySnapshot in plain mode, MVCC write conflicts by variant. After an MVCC conflict COMMIT reports "no transaction is active": roll back, do not retry the commit.
4. Checkpoint on a schedule (TRUNCATE). A 5-minute soak grew the plain WAL to 114 MB against a 696 KB database. A test checks the WAL size.
5. Never wrap a write in a timeout that can drop a COMMIT in flight (upstream Turso issue 11507). No passive checkpointing.
6. Consider one writer queue in the server so plain mode retries almost never.

## Consequences
Predictable behaviour and bounded disk use. Revisit if Turso exposes typed MVCC errors or fixes 11507: change the retry classifier in `crewlog`.

Edit (2026-12-26): the server's own checkpoint and its writes now take turns inside `TursoStore`, and in MVCC mode its reads too, so they wait for each other instead of retrying (point 2 still holds for other programs and other stores on the file). Point 5 stands: the wait is for the turn, before a statement starts, and no write or COMMIT is under a timeout.
