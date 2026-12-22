# Progress

What each part of harbormaster does today, and how well that is checked. The README's progress map and score are generated from this page by `scripts/progress_map.py`; run it and commit the SVGs in the same PR as any change here. Task-by-task progress is in [plan-0.1.0.md](plan-0.1.0.md).

The states and the score are copied from rcad-kernel's `docs/PROGRESS.md`; nothing here is new. Each row cites the tests it rests on. Where nothing measures a feature, it is marked unchecked rather than guessed.

## States

| State | Meaning |
|---|---|
| verified | A test under a crate's `tests/` checks it against a reference independent of the code under test: a closed-form value, exact arithmetic, or values worked by hand. |
| unchecked | The code exists, but its tests only check harbormaster against itself: a round trip through its own writer and reader, or agreement with another part of harbormaster. |
| partial | Part of the planned scope is coded; the rest waits on the open tasks. |
| broken | A test or corpus records wrong answers on purpose, or the docs say it gives wrong results. |
| missing | No code yet. |

## Releases

Next release: 0.1.0

Every row names the release it belongs to. The README shows two maps from the same table: the release declared on the line above, and the whole path (every row through 0.4.0; rows past that are not planned yet). The release PR changes the declared line. It is declared, not worked out from the states: 0.1.0 waits on turso 0.9.0 going stable, which no row measures, and the docs rows stay `unchecked` for good. Work not yet planned to a release has no row; it is in [roadmap.md](roadmap.md).

## Score

Weights: verified 1, unchecked ½, partial ¼, broken and missing 0. An area's score is the mean weight of its rows, and the overall score is the mean of the areas, so every area counts the same however many rows it has. `scripts/test_progress_map.py` checks the scoring, and CI fails if the SVGs are out of date.

## Features

| Area | Feature | State | Release | Evidence |
|---|---|---|---|---|
| crewlog | `numbered_placeholders` | verified | 0.1.0 | `crates/crewlog/tests/placeholders.rs`: hand-written inputs and outputs |
| crewlog | `Store` trait (spike C schema) | verified | 0.1.0 | `tests/common/mod.rs`, the contract run on both backends: hand-written counts, versions and bodies |
| crewlog | Turso backend (notes, tasks) | verified | 0.1.0 | `tests/turso_store.rs`: the contract, and data surviving a reopen, on a real Turso database |
| crewlog | `connect(url)`: Turso, SQLite and MVCC URLs | verified | 0.1.0 | `tests/connect.rs`: each URL form, and the errors for an unknown scheme or option |
| crewlog | `connect(url)`: Postgres URLs | verified | 0.1.0 | `tests/connect_pg.rs`: `postgres://` and `postgresql://` open Postgres, and notes and claims through the connected store give hand-written results; a dead server is an error |
| crewlog | Turso: bounded retries by error type | verified | 0.1.0 | `crates/crewlog/tests/busy.rs`: a second connection holds the write lock; the write fails with `Busy { attempts: 8 }` after at least the 635 ms of backoff and under four times that, succeeds when the lock is released mid-retry, and a read is not blocked |
| crewlog | Turso: checkpoints and WAL-size test | verified | 0.1.0 | `tests/checkpoint.rs`, `harbormaster/tests/binary.rs`: the WAL file measured on disk is 0 after a checkpoint, on a schedule and under the server |
| crewlog | Note search: literal keywords and explicit patterns | verified | 0.1.0 | the contract's search tests, on both backends, with hand-written bodies and patterns |
| crewlog | Turso: MVCC opt-in | verified | 0.1.0 | `tests/mvcc.rs`, `two_writers.rs`: the contract in MVCC mode, a reopen, refusal to switch a plain file, one winner among racing claims |
| crewlog | Postgres backend (`PgStore`, sqlx) | verified | 0.1.0 | `tests/pg_store.rs`: the contract against real Postgres 18.7 and 19.0 in CI |
| crewlog | Claim leases: expiry, renew_lease, reclaim | verified | 0.1.0 | the contract's lease tests (`a_leased_claim_sets_the_expiry` and eleven more) on Turso, MVCC and Postgres, with hand-written times: only an open task can be claimed, expiry at exactly `lease_until`, renew_lease only by the owner, reclaim only after expiry, both only at the claim's version, every claim ends, at most 7 days ahead, and an abandoned one can be taken over from that second. `tests/claim_races.rs`: claims, renewals, takeovers and releases racing over six connections on each backend |
| crewlog | Databases made before leases are migrated | verified | 0.1.0 | `tests/lease_migration.rs`: a file with the rc.1 schema, in plain WAL and in MVCC mode, keeps its tasks and gains the column; `migrate` twice is harmless. The contract's `a_stored_claim_with_no_lease_is_freed_only_by_its_owner`: rows inserted by SQL as `0.1.0-alpha.1` stored them stay as they are, on Turso, MVCC and Postgres |
| harbormaster | Minimal server (JSON lines over loopback TCP) | verified | 0.1.0 | `harbormaster/tests/server.rs`: hand-written requests and replies, the 1 MiB line limit at, under and over |
| harbormaster | Reads while writes run (plain and MVCC) | verified | 0.1.0 | `harbormaster/tests/read_while_write.rs`: four writers and four readers on a real server; every reply ok, counts never go backwards, the final count equals the writes made |
| harbormaster | Writer queue | verified | 0.1.0 | `harbormaster/tests/queue.rs`: ordering, one winner among concurrent claims, a failed write does not stop it |
| crewlog | Indexes and an edges table (tentative) | missing | 0.5.0 | each needs its own ADR first; no code |
| crewlog | Vector search (tentative) | missing | 0.6.0 | needs its own ADR first; no code |
| crewlog | C ABI and bindings (tentative) | missing | 0.7.0 | SPEC open question; no code |
| harbormaster | Lease operations over the wire | verified | 0.1.0 | `harbormaster/tests/server.rs`: leased claim, 900 seconds for a claim that names no length, a length over 7 days refused, a claimer that goes away loses the task when its claim ends, a held task refused, renew_lease and reclaim at the claim's version only, reclaim after a zero-second lease, negative ttl refused, and the server's own clock sets the expiry |
| harbormaster | Lightweight MCP server | verified | 0.1.0 | `crates/mcp/tests/spec.rs`: the binary over stdio, using no harbormaster code. Discovery, tool list and error codes against the published MCP specification of 2026-07-28, and the handshake of the four legacy revisions; [ADR 0051](adr/0051-mcp-follows-the-2026-07-28-schema.md) lists the known deviations. Each tool's request and reply against lines written by hand in the form USAGE.md gives (the test does not read the file), played by a fake server. Reconnecting is tested only in `tests/mcp.rs`, against a hand-written fake and through the library, not the binary |
| harbormaster | Authentication | missing | 0.4.0 | planned for 0.4.0; [ADR 0016](adr/0016-authentication-proposal.md) is a proposal |
| harbormaster | Non-loopback listening (tentative) | missing | 0.8.0 | needs authentication first; no code |
| harbormaster | API freeze and 1.0.0 review (tentative) | missing | 1.0.0 | 0.9.0 is the release candidate; nothing is published before GP decides |
| client | Client library | verified | 0.1.0 | `crates/client/tests/wire.rs`: a hand-written server that shares no harbormaster code compares every operation's request, as JSON, with a fixed line and answers with fixed lines; decoded values, errors and cut-off replies are checked by hand. Nine of the fourteen operations are also looked up in `docs/USAGE.md`; `get_note`, `search_notes`, `search_notes_pattern`, `get_task` and `list_tasks` are compared only with lines in the test. `tests/client.rs` runs against the real server. `wire.rs` calls only the `bool` lease methods, which drop `lease_until`; the `_until` methods that return it are checked only in `tests/client.rs` |
| client | Claude Code skill | unchecked | 0.1.0 | `skills/harbormaster/SKILL.md`, ADR 0023; a test keeps it in step with the MCP tools, but nothing measures whether agents follow it |
| docs | Spec, plan and ADRs | unchecked | 0.1.0 | no test reads them |
| docs | Progress map and roadmap | unchecked | 0.1.0 | `scripts/test_progress_map.py` checks the map's scoring against hand values, but nothing checks the Mermaid roadmap or the README |
