# harbormaster spec

Status: draft for 0.1.0, 2026-12-20. Every decision made while building goes in `docs/adr/` (numbered); this file says what the system is and does, the plan says how we get there.

## Goals
- A small server that records notes and hands out tasks, on top of a storage layer (`crewlog`) that works the same on embedded Turso and on Postgres.
- Few dependencies, plain SQL, no ORM (ADR 0001).
- Correct under concurrency and crashes: no task is claimed twice, no note is lost.

## Non-goals for 0.1.0
Authentication, clustering, a web UI, publishing to crates.io (waits for GP's yes; the licence is set, ADR 0020), power-loss testing.

## Components
- `crewlog` (library): the `Store` trait and two backends, `TursoStore` and `PgStore`.
- `harbormaster` (binary): a minimal server over a `Store`, with one internal writer queue so writes never collide (ADR 0002, point 6).

## Data model
Spike C schema (battle-tested), minimal on purpose. Postgres uses `BIGINT` for `ts` and `version`; Turso uses `INTEGER`. Extensions (indexes, an edges table, vectors) each get their own ADR; none are in yet.

`notes`, append-only and idempotent:
| Column | Type | Meaning |
|---|---|---|
| `id` | TEXT primary key | UUID |
| `ts` | integer, not null | unix seconds, i64 |
| `author` | TEXT, not null | who wrote it |
| `kind` | TEXT, not null | decision, handoff, observation, ... |
| `body` | TEXT, not null | the text |

`tasks`:
| Column | Type | Meaning |
|---|---|---|
| `id` | TEXT primary key | |
| `title` | TEXT, not null | |
| `state` | TEXT, not null | `open`, then `claimed` |
| `owner` | TEXT | NULL until claimed |
| `version` | integer, not null | starts at 0, +1 per claim |
| `lease_until` | integer | unix seconds at which the claim ends; NULL when nobody holds the task, and for a claim stored without a lease by `0.1.0-alpha.1` or older |

No indexes beyond the primary keys. Note search scans `body` with `LIKE` (see ADR 0011).

## Store trait
Async. SQL is written once with `?` and rewritten to `$n` for Postgres.
- `migrate()`: create the tables if missing.
- `insert_note(&Note)`: `ON CONFLICT (id) DO NOTHING`, so a repeat insert is a no-op.
- `get_note(id) -> Option<Note>`; `count_notes() -> i64`.
- `search_notes(keyword) -> Vec<Note>`: the keyword is plain text, matched anywhere in `body`, ignoring case (Turso: ASCII letters only; Postgres: the database's locale; ADR 0050); `%`, `_` and `\` are ordinary characters.
- `search_notes_pattern(pattern) -> Vec<Note>`: a SQL `LIKE` pattern for the whole body, ignoring case as `search_notes` does; `%` any run, `_` one character, `\` escapes. A separate, explicit operation, never the default (ADR 0011).
- `insert_task(id, title)`: starts as `open`, owner NULL, version 0.
- `claim_task_leased(id, owner, expected_version, now, ttl) -> bool`: `UPDATE tasks SET owner=?, state='claimed', version=version+1, lease_until=? WHERE id=? AND version=? AND state='open'`, where `lease_until` is `now + ttl`; one row updated means the claim won, so of two claimers with the same version only one gets `true`. Only an open task can be claimed (ADR 0052). There is no other way to claim, so every claim ends (ADR 0056).
- `renew_lease(id, owner, version, now, ttl) -> bool`: moves the end of the owner's live lease (`now < lease_until`) to `now + ttl`. `version` must be the claim's version, which stays the same.
- `reclaim_expired(id, owner, version, now, ttl) -> bool`: gives a task whose lease has ended (`now >= lease_until`) to `owner` with a new lease. `version` must be the ended claim's version, which rises by one.
- In these three a `ttl` over `MAX_LEASE_SECS` (604800, 7 days) is `Error::Config` and nothing changes. `DEFAULT_LEASE_SECS` (900) is the length for a caller that names none.

`connect(config)` picks the backend from the URL: `turso://path` or `sqlite://path` (Turso), `turso://path?mvcc` (Turso with MVCC), `postgres://...` (Postgres).

## Contract tests
Every backend passes the same tests.
1. `migrate` twice is harmless.
2. Inserting the same note twice leaves one note.
3. `get_note` returns what was inserted, `None` for an unknown id; `count_notes` matches.
4. `search_notes` finds a keyword in `body`, ignoring ASCII case on every backend, oldest first, and treats `%`, `_` and `\` literally; `search_notes_pattern` applies `LIKE` wildcards and `\` escapes to the whole body.
5. A new task is `open`, owner NULL, version 0; the first claim with version 0 returns true and sets owner, state `claimed`, version 1; a second claim with version 0 returns false, and so does one at the current version until the task is released.
6. Concurrent claims of one task: exactly one true. A renewal and takeovers at the end of a lease: exactly one true.
7. Data survives closing and reopening.
8. Errors: `Busy { attempts }` when retries run out, `Backend(msg)` otherwise; new variants may be added.
9. An abandoned claim can be taken over from the second it ends. A lease over 7 days is refused and changes nothing. A stored claim with no lease is left as it is, and only its owner can free it.

## Turso backend
Plain WAL by default. MVCC is opt-in, chosen when the database is created, never switched later. Retry only on `Busy` and `BusySnapshot`, bounded with backoff. Scheduled TRUNCATE checkpoint, with a test that the WAL stays small. No timeout around a write. See ADR 0002.

## Postgres backend
`sqlx` with a connection pool. Statements use `?` and are rewritten to `$n` (`numbered_placeholders`). `claim_task_leased` is the single conditional `UPDATE` above, which is atomic in Postgres. Tested against a temporary localhost-only Postgres with dummy data, removed afterwards.

## Server (minimal)
Operations: the Store trait's operations over a local interface. On the wire `claim_task` takes an optional `ttl`, 900 seconds when left out, and `claim_task_leased` is a second name for it (ADR 0056). Request lines are capped at 1 MiB (ADR 0013). The server runs the scheduled checkpoint on a Turso database, every 60 seconds or `HARBORMASTER_CHECKPOINT_SECS`. The wire format and any C binding are decided in ADRs; OPEN: GP raised a C ABI so other languages can talk to Postgres and Turso quickly. Not in 0.1.0 unless GP says so.

## Later
The milestones after 0.1.0, by crate, are in [roadmap.md](roadmap.md). Open: an MCP server and Claude Code skill (0.3.0), a C ABI and bindings (above), authentication ([ADR 0016](adr/0016-authentication-proposal.md), proposed). Claim leases are built ([ADR 0019](adr/0019-claim-leases.md)).

## Quality bar
fmt, clippy `-D warnings`, tests written first, CI green, signed commits, GP co-author on every commit, gpullela reviewer on every PR, advisor review before 0.1.0.

## Versioning
`0.0.x` now, `0.1.0-rc.N` once both backends work on a turso pre-release, `0.1.0` after turso 0.9.0 is stable and the pin is on it (ADR 0003). Nothing is published.
