# Progress

What each part of harbormaster does today, and how well that is checked. The README's progress map and score are generated from this page by `scripts/progress_map.py`; run it and commit the SVGs in the same PR as any change here. The checklist for 0.2.0-alpha.1 is [plan-0.2.0-alpha.1.md](plan-0.2.0-alpha.1.md).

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

Next release: 0.2.0

Every row names the release it belongs to. The README shows two maps from the same table: the release declared on the line above, and the whole path (every row, through 1.0.0; rows past 0.4.0 are tentative). The release PR changes the declared line. It is declared, not worked out from the states: the docs rows stay `unchecked` for good. The 0.2.0 milestone covers both 0.2.0-alpha.1 and 0.2.0-alpha.2 ([ADR 0054](adr/0054-release-order.md)); the `missing` rows in it are the alpha.2 features. Work not yet planned to a release has no row; it is in [roadmap.md](roadmap.md).

## Score

Weights: verified 1, unchecked ½, partial ¼, broken and missing 0. An area's score is the mean weight of its rows, and the overall score is the mean of the areas, so every area counts the same however many rows it has. `scripts/test_progress_map.py` checks the scoring, and CI fails if the SVGs are out of date.

## Features

| Area | Feature | State | Release | Evidence |
|---|---|---|---|---|
| crewlog | `numbered_placeholders` | verified | 0.2.0 | `crates/crewlog/tests/placeholders.rs`: hand-written inputs and outputs |
| crewlog | `Store` trait (spike C schema) | verified | 0.2.0 | `tests/common/mod.rs`, the contract run on both backends: hand-written counts, versions and bodies |
| crewlog | Turso backend (notes, tasks) | verified | 0.2.0 | `tests/turso_store.rs`: the contract, and data surviving a reopen, on a real Turso database |
| crewlog | `connect(url)`: Turso, SQLite and MVCC URLs | verified | 0.2.0 | `tests/connect.rs`: each URL form, and the errors for an unknown scheme or option |
| crewlog | `connect(url)`: Postgres URLs | verified | 0.2.0 | `tests/connect_pg.rs`: `postgres://` and `postgresql://` open Postgres, and notes and claims through the connected store give hand-written results; a dead server is an error |
| crewlog | Turso: bounded retries by error type | verified | 0.2.0 | `crates/crewlog/tests/busy.rs`: a second connection holds the write lock; the write fails with `Busy { attempts: 8 }` after at least the 635 ms of backoff and under four times that, succeeds when the lock is released mid-retry, and a read is not blocked |
| crewlog | Turso: checkpoints and WAL-size test | verified | 0.2.0 | `tests/checkpoint.rs`, `harbormaster/tests/binary.rs`: the WAL file measured on disk is 0 after a checkpoint, on a schedule and under the server |
| crewlog | Note search: literal keywords and explicit patterns | verified | 0.2.0 | the contract's search tests, on both backends, with hand-written bodies and patterns |
| crewlog | Turso: MVCC opt-in | verified | 0.2.0 | `tests/mvcc.rs`, `two_writers.rs`: the contract in MVCC mode, a reopen, refusal to switch a plain file, one winner among racing claims |
| crewlog | Postgres backend (`PgStore`, sqlx) | verified | 0.2.0 | `tests/pg_store.rs`: the contract against real Postgres 18.7 and 19.0 in CI |
| crewlog | Claim leases: expiry, renew_lease, reclaim | verified | 0.2.0 | the contract's lease tests (`a_leased_claim_sets_the_expiry` and eleven more) on Turso, MVCC and Postgres, with hand-written times: only an open task can be claimed, expiry at exactly `lease_until`, renew_lease only by the owner, reclaim only after expiry, both only at the claim's version, every claim ends, at most 8 hours ahead, and an abandoned one can be taken over from that second. `tests/claim_races.rs`: claims, renewals, takeovers and releases racing over six connections on each backend |
| crewlog | Databases made before leases are migrated | verified | 0.2.0 | `tests/lease_migration.rs`: a file with the rc.1 schema, in plain WAL and in MVCC mode, keeps its tasks and gains the column; `migrate` twice is harmless. `tests/schema_version.rs`: on Postgres, a table made without the column gains it and keeps its task (`a_postgres_database_from_before_leases_gains_the_column_and_keeps_its_tasks`). The contract's `a_stored_claim_with_no_lease_is_freed_only_by_its_owner`: rows inserted by SQL as `0.1.0-alpha.1` stored them stay as they are, on Turso, MVCC and Postgres |
| crewlog | Task lifecycle: list, done, failed, release; claims carry a version | verified | 0.2.0 | the contract on Turso, MVCC and Postgres (`list_tasks_orders_by_id_and_filters_by_state`, `finish_needs_the_live_claim_at_its_version`, `release_reopens_the_task_and_fences_the_old_holder` and others), with hand-written states and versions; `harbormaster/tests/server.rs`: `tasks_are_listed_finished_and_released` ([ADR 0043](adr/0043-task-lifecycle.md)) |
| crewlog | Fenced notes: refused once the claim is gone | verified | 0.2.0 | the contract's `a_fenced_note_*` tests on Turso, MVCC and Postgres; `harbormaster/tests/server.rs`: `a_fenced_note_is_written_only_under_a_live_claim` ([ADR 0044](adr/0044-fenced-notes.md)) |
| harbormaster | Minimal server (JSON lines over loopback TCP) | verified | 0.2.0 | `harbormaster/tests/server.rs`: hand-written requests and replies, the 1 MiB line limit at, under and over, and one error then a closed connection for a line that is not JSON |
| harbormaster | Reads while writes run (plain and MVCC) | verified | 0.2.0 | `harbormaster/tests/read_while_write.rs`: four writers and four readers on a real server; every reply ok, counts never go backwards, the final count equals the writes made |
| harbormaster | Writer queue | verified | 0.2.0 | `harbormaster/tests/read_while_write.rs`: every write made through four connections succeeds and is counted; with the queue changed to run its jobs at once, both of its tests fail (tried by hand, 2026-12-22). `harbormaster/tests/queue.rs` checks order, one winner and that a failed write does not stop the queue, but it passes with that change, so it does not show there is one writer |
| crewlog | Indexes (tentative) | missing | 0.5.0 | needs its own ADR first; no code. Links between tasks have their own row; the rest of the graph layer ([GRAPH.md](GRAPH.md)) has no release number, so it has no row |
| crewlog | Vector search (tentative) | missing | 0.6.0 | needs its own ADR first; no code |
| crewlog | C ABI and bindings (tentative) | missing | 0.7.0 | SPEC open question; no code |
| harbormaster | Lease operations over the wire | verified | 0.2.0 | `harbormaster/tests/server.rs`: leased claim, 900 seconds for a claim that names no length, a length over 8 hours refused, a claimer that goes away loses the task when its claim ends, a held task refused, renew_lease and reclaim at the claim's version only, reclaim after a zero-second lease, negative ttl refused, and the server's own clock sets the expiry |
| harbormaster | Claim and renew replies say when the lease ends | verified | 0.2.0 | `harbormaster/tests/server.rs`: `claim_renew_and_reclaim_replies_say_when_the_lease_ends`, `a_refused_lease_request_has_no_lease_until`; `client/tests/client.rs`: `lease_calls_can_return_when_the_lease_ends`; `mcp/tests/mcp.rs`: `task_claim_and_task_renew_say_when_the_lease_ends` ([ADR 0049](adr/0049-lease-until-in-replies.md)) |
| harbormaster | Exit when the writer task stops | verified | 0.2.0 | `harbormaster/tests/reliability.rs`, on Postgres only: in `a_server_that_lost_the_database_to_another_exits_and_writes_nothing` another server takes the database, the first one's writer stops at its next write, and the program exits with status 1 ([ADR 0058](adr/0058-one-server-per-postgres-database.md)). A writer that stops because it panicked is tested only inside `harbormaster/src/server.rs` (`serve_returns_when_the_writer_task_dies`), without the program's exit status ([ADR 0032](adr/0032-exit-when-the-writer-stops.md)) |
| harbormaster | Clean shutdown on SIGINT and SIGTERM | verified | 0.2.0 | `harbormaster/tests/binary.rs`, Unix only: exit 0 and an empty WAL on each signal, and every acknowledged note still there after a shutdown under load. Turso only; the 10-second limit on busy connections is not tested ([ADR 0046](adr/0046-graceful-shutdown.md)) |
| harbormaster | No acknowledged note lost and one winner per claim through kills, restarts and cut links | verified | 0.2.0 | `harbormaster/tests/reliability.rs` on Turso, run locally (CI runs this file on Postgres; only the full-disk test uses Turso there): `kill -9` during writes, a restart, a full disk, racing claimers, a cut and a frozen link, checked against the list of acknowledged writes. Power loss is not tested ([ADR 0039](adr/0039-reliability-suite.md)) |
| harbormaster | The same reliability tests on Postgres | verified | 0.2.0 | `harbormaster/tests/reliability.rs` with `HARBORMASTER_TEST_PG_URL` set, as CI does. The full-disk test stays on Turso, and a crash of Postgres itself is not tested ([ADR 0045](adr/0045-reliability-suite-on-postgres.md)) |
| harbormaster | Private-mesh listening with a peer allowlist (experimental) | unchecked | 0.2.0 | `harbormaster/tests/access.rs`: hand-written addresses inside and outside each range, refused binds, and a peer outside the list dropped on loopback. No test listens on a mesh address, and it has not run on a real mesh ([ADR 0042](adr/0042-mesh-bind-and-allowlist.md)) |
| harbormaster | Lightweight MCP server | verified | 0.2.0 | `crates/mcp/tests/spec.rs`: the binary over stdio, using no harbormaster code. Discovery, tool list and error codes against the published MCP specification of 2026-07-28, and the handshake of the four legacy revisions; [ADR 0051](adr/0051-mcp-follows-the-2026-07-28-schema.md) lists the known deviations. Each tool's request and reply against lines written by hand in the form USAGE.md gives (the test does not read the file), played by a fake server. Reconnecting is tested in `tests/mcp.rs` and `crates/mcp/tests/no_server.rs`: peers that freeze and the time limits against hand-written fakes through the library, and a start with no server through the binary, against the real server once it is up ([ADR 0055](adr/0055-mcp-without-a-server.md)) |
| crewlog | Every claim has an end time by default | verified | 0.2.0 | 900 seconds if none is given, 8 hours at most ([ADR 0056](adr/0056-every-claim-has-an-end.md)): the contract's `an_abandoned_claim_can_be_taken_over_when_the_default_ends` and `a_lease_longer_than_the_limit_is_refused_and_changes_nothing` on Turso, MVCC and Postgres, with hand-written times, and `harbormaster/tests/server.rs` over the wire: `a_claim_that_names_no_length_gets_the_default`, `a_claimer_that_goes_away_keeps_the_task_only_until_the_default_ends` and `a_claim_with_a_bad_length_is_an_error_and_the_task_stays_open` |
| harbormaster | Backup command | missing | 0.2.0 | planned for 0.2.0-alpha.2; not built ([ADR 0054](adr/0054-release-order.md)) |
| harbormaster | Limit on workers per repository | missing | 0.2.0 | planned for 0.2.0-alpha.2; not built ([ADR 0054](adr/0054-release-order.md)) |
| harbormaster | Tasks with a brief and an addressee | missing | 0.2.0 | planned for 0.2.0-alpha.2; not built ([ADR 0054](adr/0054-release-order.md)) |
| harbormaster | Links between tasks | missing | 0.2.0 | planned for 0.2.0-alpha.2; not built ([ADR 0054](adr/0054-release-order.md)) |
| harbormaster | Windows check in CI | missing | 0.2.0 | planned for 0.2.0-alpha.2; not built ([ADR 0054](adr/0054-release-order.md)) |
| harbormaster | A token per machine | missing | 0.3.0 | planned for 0.3.0; [ADR 0016](adr/0016-authentication-proposal.md) is a proposal |
| harbormaster | The rest of authentication | missing | 0.4.0 | planned for 0.4.0; [ADR 0016](adr/0016-authentication-proposal.md) is a proposal |
| harbormaster | Public-network listening (tentative) | missing | 0.8.0 | needs authentication and TLS first; public and wildcard addresses are refused today |
| harbormaster | API freeze and 1.0.0 review (tentative) | missing | 1.0.0 | 0.9.0 is the release candidate. `0.1.0-alpha.1` is on crates.io ([ADR 0028](adr/0028-first-release-0-1-0-alpha-1.md)); 1.0.0 is published when GP decides |
| client | Client library | verified | 0.2.0 | `crates/client/tests/wire.rs`: a hand-written server that shares no harbormaster code compares every operation's request, as JSON, with a fixed line and answers with fixed lines; decoded values, errors and cut-off replies are checked by hand. Nine of the fourteen operations are also looked up in `docs/USAGE.md`; `get_note`, `search_notes`, `search_notes_pattern`, `get_task` and `list_tasks` are compared only with lines in the test. `tests/client.rs` runs against the real server. `wire.rs` calls only the `bool` lease methods, which drop `lease_until`; the `_until` methods that return it are checked only in `tests/client.rs` |
| client | Claude Code skill | unchecked | 0.2.0 | `skills/harbormaster/SKILL.md`, ADR 0023; a test keeps it in step with the MCP tools, but nothing measures whether agents follow it |
| docs | Spec, plan and ADRs | unchecked | 0.2.0 | no test reads them |
| docs | Progress map and roadmap | unchecked | 0.2.0 | `scripts/test_progress_map.py` checks the map's scoring against hand values, but nothing checks the Mermaid roadmap or the README |
