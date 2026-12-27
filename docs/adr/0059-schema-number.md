# 0059. The database has a schema number

Status: accepted, 2026-12-22.

## Context
Nothing in a database said which version of harbormaster had last changed its tables. An older server would open a newer database and ignore rules it does not know. `migrate` had no way to refuse.

## Decision
- A table `schema_version (id, version)` has one row, with `id` 1. A database without the table, or without the row, is from before the number. This version writes 1.
- Each change to the tables is a numbered step. A step is not edited once it is merged.
- `migrate` does nothing if the number is the one it knows. If the number is lower or absent, it creates missing tables, runs the missing steps and writes the number. The number is never lowered.
- If the number is higher, `migrate` changes nothing and gives `Error::Unsupported`: "this database has schema 2; this harbormaster knows up to 1; use a newer one". The server exits 1.
- On Postgres, every time a store takes the lock of ADR 0058 it reads the number, and keeps the lock only if it knows it. So `hold()` refuses a newer database too, and a server that lost the lock's connection, while a newer one upgraded and stopped, writes nothing: its next write gives the same error and it exits 1. The number is read within the 10 seconds in which the lock is asked for; if no answer comes in that time, the error is `Error::NotHeld`. Reads do not take the lock: a server that lost its lock keeps answering reads from a newer database until its next write.

The server takes the lock before it calls `migrate`, so no other server can raise the number between its check and the lock.

Every released server reads these to refuse a newer database, so they must never change: the table name `schema_version`, the row with `id` 1, and `version` as a 64-bit integer. A step that changed them would turn the clear refusal into a backend error or a wrong number. A database shared with another program that has its own `schema_version` table without these columns fails to start with a backend error.

On Postgres an upgrade is one transaction:
1. It takes the lock of ADR 0058 until the transaction ends, so a store that never called `hold()` keeps no lock afterwards. A server already has the lock and upgrades on the connection that holds it. If another server keeps the lock for 10 seconds, the upgrade fails with `Error::NotHeld`.
2. It reads the number again, now that no one else can change it. The transaction is `READ COMMITTED` whatever the database's default is; at a stricter level this read could return the number from before the wait.
3. It locks `notes`, then `tasks`, runs the steps, writes the number and commits. A fenced note takes the two tables in that order too. Without this lock, an upgrade with fenced notes being written ended in deadlocks.

On Turso the statements run one by one, each safe to repeat, and the number is written last. An upgrade that was cut off is completed at the next start. After writing, `migrate` reads the number once more, in case a newer version upgraded the file in the meantime.

## Rejected
- `PRAGMA user_version`: Postgres has nothing like it, so there would be two mechanisms.
- Trusting the number read before the lock. Two versions that start together could leave a newer database with the older number.
- The release version as the number. Two builds between releases can have different tables.
- Steps that undo an upgrade. Copy the database first instead.

## Consequences
- No version before this change reads the number: `0.1.0-alpha.1` and `0.2.0-alpha.1` open any database, also a newer one. Stop all of them before an upgrade and never start one on an upgraded database.
- The statements that create the tables from before the number, and lock `notes` and `tasks`, run on every upgrade, not only from no number. With one step this is harmless. A step that renames or drops `notes`, `tasks` or `lease_until` has to change them first, or the upgrade after it creates the old table or column again.
- A current database is not repaired: if someone drops a table by hand, `migrate` does not create it again.
- An upgrade on Postgres waits up to 10 seconds for each lock, and reads and writes wait while it runs. If the lock on `notes` or `tasks` is not free in time, `migrate` gives `Error::Backend` and changes nothing.
- `migrate` can now give `Error::Unsupported` and `Error::NotHeld`; `hold()` and, after a lost lock connection, a write can give `Error::Unsupported`. No signature changes.

Tests: `crewlog/tests/schema_version.rs`, `crewlog/tests/hold_pg.rs`, the unit tests in `crewlog/src/schema.rs`, where an older and a newer build meet on one database, and the real server in `harbormaster/tests/reliability.rs`.

Sources: [PostgreSQL, transaction isolation](https://www.postgresql.org/docs/18/transaction-iso.html), [advisory locks](https://www.postgresql.org/docs/18/explicit-locking.html#ADVISORY-LOCKS), [`lock_timeout`](https://www.postgresql.org/docs/18/runtime-config-client.html#GUC-LOCK-TIMEOUT).

Revisit: if a database must be opened by two versions at once. The number would then have to say which older versions may still write.

Edit (2026-12-27): `migrate` also makes a missing index, and that alone changes no number ([ADR 0151](0151-index-the-unfinished-tasks-by-repo.md)).
