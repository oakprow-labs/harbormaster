## Turso write rules, 2026-12-20

From the Turso stress test GP approved (plain and MVCC correct at 10-200 workers, bursts, soak, 120 SIGKILLs per mode). Power-loss testing is deferred.

1. Plain WAL mode by default. MVCC is opt-in, chosen once when the database is created, never switched on a live database.
2. Retries are a bounded loop with backoff; past the cap the caller gets a clear error.
3. Retryable errors are matched by type, not text: Busy and BusySnapshot in plain mode; MVCC write conflicts by variant. After an MVCC conflict COMMIT reports "no transaction is active": roll back, do not retry the commit.
4. Checkpoint on a schedule (TRUNCATE). A 5-minute soak grew the plain WAL to 114 MB against a 696 KB database. Test the WAL size.
5. Never wrap a write in a timeout that can drop a COMMIT in flight (upstream Turso issue 11507). No passive checkpointing.
6. Consider one writer queue inside the server so plain mode retries almost never.

Revisit: if Turso exposes typed MVCC errors or fixes 11507; change the retry classifier and drop rule 5's caution in `crewlog`.
