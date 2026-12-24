# 0058. One server per Postgres database

Status: accepted, 2026-12-22. Updates ADR 0032.

## Context
All writes go through one task in one server (ADR 0002), and leases use that server's clock (ADR 0019). A second server on the same Turso file is refused, because Turso locks the file. On Postgres nothing stopped it: two servers with different clocks, or an old version left running after an upgrade, could work on the same tasks by different rules.

## Decision
- The server calls a new method, `Db::hold()`, before `migrate`. On Postgres it takes a session advisory lock. From then on every write, and `migrate`, runs on the connection that has the lock. Reads keep using the pool. On Turso it does nothing.
- The lock is `pg_try_advisory_lock(1212240450, <oid of the current schema>)`. The first number is "HARB" in ASCII and must never change, or two versions would not keep each other out. The schema is in the key because servers in two schemas of one database share no tables.
- A second server asks every 250 milliseconds for 10 seconds, then exits 1 with "another harbormaster server is using this database".
- If the connection is lost, a write in progress fails, as before. The next write first checks the old connection, for at most 5 seconds, then connects again and asks for the lock for up to 10 seconds. If it does not get it, it gives the new `Error::NotHeld` and writes nothing, the writer task stops, and the server exits 1 (ADR 0032).
- A `Store` opened without `hold()` neither takes the lock nor respects it. Programs that embed `crewlog` choose.

It keeps asking for 10 seconds because Postgres finishes the statement of a killed server before it frees the lock.

## Rejected
- A lock on a connection beside the pool. Writes would not notice when that one connection is lost, and would continue unprotected.
- A row with a heartbeat. It needs expiry rules of its own for what Postgres already does.
- Waiting for the lock without a limit. A second server would look as if it were starting for as long as the first one runs.
- Taking the lock inside `connect` or `migrate`. A program that uses two stores for the same tables would stop working.

## Consequences
- Two servers on the same Postgres tables no longer work.
- `0.1.0-alpha.1` and `0.2.0-alpha.1` do not take the lock, so nothing keeps them off a database that a newer server uses. Stop all of them before you start the new version.
- If a write finds Postgres unreachable and it stays so for 10 to 15 seconds, the server exits; a supervisor has to restart it. It takes the longer time when the old connection hangs instead of closing. Before, it stayed up and writes failed until Postgres was back.
- A server that lost its connection while idle notices at its next write. Until then it still answers reads, even if another server has taken over.
- Do not put a pooler in transaction mode in between: session locks do not work through one ([PgBouncer features](https://www.pgbouncer.org/features.html)).
- If the server's machine vanishes without closing its connections, the lock stays until Postgres notices.
- `crewlog` uses tokio's `sync` feature. No new dependency.

Tests: `crewlog/tests/hold_pg.rs`, the `Store` contract on a store that holds its database (`crewlog/tests/pg_store.rs`), and the real server in `harbormaster/tests/reliability.rs`.

Source: a session lock is kept until it is released or the session ends ([PostgreSQL, advisory locks](https://www.postgresql.org/docs/18/explicit-locking.html#ADVISORY-LOCKS)).

Revisit: when one server is no longer enough for a database. Leases would then need the database's clock.

Edit (2026-12-23): when a write finds Postgres unreachable (third consequence above), the exit can take up to 5 seconds longer, while the last replies are sent (ADR 0032).
