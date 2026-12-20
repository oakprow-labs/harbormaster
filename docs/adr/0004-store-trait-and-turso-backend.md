# 0004. Store trait and the Turso backend

Status: accepted, 2026-12-20

## Context
harbormaster needs one storage interface with a Turso backend now and a Postgres backend later (ADR 0001).

## Decision
- `Store` has three async operations: `insert`, `claim` (oldest unclaimed entry goes to one worker, atomically, in a single `UPDATE ... RETURNING`) and `search` (literal substring via `instr`, so `%` and `_` match themselves).
- `Entry`, `Error` and the trait's results are `#[non_exhaustive]` so they can grow without breaking callers. The entry fields (`id`, `body`, `claimed_by`) are provisional until the server needs more.
- `TursoStore` follows ADR 0002: plain WAL, a bounded retry (8 attempts, backoff from 5 ms doubling) on `turso::Error::Busy` and `BusySnapshot` only, matched by type, then `Error::Busy { attempts }`. Rejected: matching error text, and an unbounded retry.
- Async fns in the trait with no `dyn Store`. Rejected: boxing futures, which nothing needs yet.

## Consequences
Not done yet, from ADR 0002: scheduled TRUNCATE checkpoints with a WAL-size test, the opt-in MVCC mode, and the server's writer queue. They follow in later PRs.

## Licence check (dependency tree, 369 packages, 2026-12-20)
All meet the minimum. Packages offering a choice are taken under their permissive option: `htmlescape` (Apache-2.0 / MIT / MPL-2.0, taken as MIT) and `r-efi` (MIT OR Apache-2.0 OR LGPL-2.1-or-later, Windows only, taken as MIT). `cfg_block` has no SPDX field but its LICENSE file is Apache-2.0. Others are MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, Unlicense, CC0 and BSL-1.0.
