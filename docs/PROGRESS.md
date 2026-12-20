# Progress

What each part of harbormaster does today, and how well that is checked. The README's progress map and score are generated from this page by `scripts/progress_map.py`; run it and commit the SVGs in the same PR as any change here. Task-by-task progress is in [plan-0.1.0.md](plan-0.1.0.md).

The states follow the rules of rcad-kernel's progress page. Each row cites the tests it rests on. Where no test measures a feature it stays unchecked rather than guessed.

## States

| State | Meaning |
|---|---|
| verified | A test checks it against a reference independent of the code under test: values worked out by hand in the test, an on-disk measure, or a real database engine (Turso, or Postgres 18.7 and 19.0 in CI). |
| unchecked | The code exists, but no test measures it, or its tests only check it against itself. |
| partial | Part of the planned scope is coded; the rest waits on an open task. |
| broken | A test or an entry in the docs says it gives wrong results. |
| missing | No code yet. |

## Score

Weights: verified 1, unchecked ½, partial ¼, broken and missing 0. An area's score is the mean weight of its rows, and the overall score is the mean of the areas, so every area counts the same however many rows it has. `scripts/test_progress_map.py` checks the scoring, and CI fails if the SVGs are out of date.

## Features

| Area | Feature | State | Evidence |
|---|---|---|---|
| crewlog | `numbered_placeholders` | verified | `crates/crewlog/tests/placeholders.rs`: hand-written inputs and outputs |
| crewlog | `Store` trait (spike C schema) | verified | `tests/common/mod.rs`, the contract run on both backends: hand-written counts, versions and bodies |
| crewlog | Turso backend (notes, tasks) | verified | `tests/turso_store.rs`: the contract, and data surviving a reopen, on a real Turso database |
| crewlog | `connect(url)`: Turso, SQLite and MVCC URLs | verified | `tests/connect.rs`: each URL form, and the errors for an unknown scheme or option |
| crewlog | `connect(url)`: Postgres URLs | unchecked | `tests/connect_pg.rs` only checks that a dead server is an error; no test opens a working Postgres through `connect` |
| crewlog | Turso: bounded retries by error type | unchecked | the retry loop runs on every call, but no test makes a statement return `Busy`, so the bound and the attempts count are never measured |
| crewlog | Turso: checkpoints and WAL-size test | verified | `tests/checkpoint.rs`, `harbormaster/tests/binary.rs`: the WAL file measured on disk is 0 after a checkpoint, on a schedule and under the server |
| crewlog | Note search: literal keywords and explicit patterns | verified | the contract's search tests, on both backends, with hand-written bodies and patterns |
| crewlog | Turso: MVCC opt-in | verified | `tests/mvcc.rs`, `two_writers.rs`: the contract in MVCC mode, a reopen, refusal to switch a plain file, one winner among racing claims |
| crewlog | Postgres backend (`PgStore`, sqlx) | verified | `tests/pg_store.rs`: the contract against real Postgres 18.7 and 19.0 in CI |
| harbormaster | Minimal server (JSON lines over loopback TCP) | verified | `harbormaster/tests/server.rs`: hand-written requests and replies, the 1 MiB line limit at, under and over |
| harbormaster | Writer queue | verified | `harbormaster/tests/queue.rs`: ordering, one winner among concurrent claims, a failed write does not stop it |
| docs | Spec, plan and ADRs | unchecked | no test reads them |
| docs | Progress map and roadmap | unchecked | `scripts/test_progress_map.py` checks the map's scoring against hand values, but nothing checks the Mermaid roadmap or the README |
