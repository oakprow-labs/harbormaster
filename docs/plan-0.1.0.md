# Plan to 0.1.0

Replaced on 2026-12-22 by the release order in [ADR 0054](adr/0054-release-order.md); kept as a record of the work done. The checklist after it was [plan-0.2.0-alpha.1.md](plan-0.2.0-alpha.1.md).

Each item is one PR on its own `aws/` branch, tests first, merged by squash when CI is green. Tick the box in the PR that does the work.

## Done
- [x] P1 `numbered_placeholders` (#1)
- [x] P2 ADRs 0001-0003, turso pinned to 0.9.0-pre.10 (#1, #2)
- [x] P3 `Store` trait and `TursoStore` (#3)

## To do
- [x] P4 Spec and plan docs, `docs/PROGRESS.md`
- [x] P5a Schema chosen: spike C, ADR 0005 (GP, 2026-12-20)
- [x] P5b Move `Store` and `TursoStore` to the new schema, `migrate`, `connect(config)`, contract tests - blocks P6 to P9
- [x] P6 Turso checkpoints (TRUNCATE) and the WAL-size test
- [x] P7 Turso MVCC opt-in at creation, with typed conflict handling (roll back, never retry COMMIT)
- [x] P8 Postgres backend (`PgStore`) and the shared contract tests run on both backends
- [x] P9 Minimal server with the writer queue
- [x] P10 Progress map SVG generator, Mermaid roadmap, README (from `docs/PROGRESS.md`)
- [x] P11 Advisor review of the whole repo
- [x] P12 Cut `0.1.0-rc.1` (version bump PR; never published)
- [ ] P13 `0.1.0` once turso 0.9.0 is stable and the pin is on it

## Order and helpers
P5b first (code for the schema). Then P6, P7 and P8 are independent and can run on separate helper branches (at most two at a time: one build slot pair on this box). P9 follows P8. P10 can start once P8 lands.

## Dates (estimates, 2026-12-20)
Pace so far: P1 to P3 in about 90 minutes including setup. Helpers in parallel, two at a time.
- `0.1.0-rc.1`: about 2026-12-22 now that the schema is settled; it moves only if P5b slips past 12-21.
- `0.1.0`: not before rc.1 plus the advisor review (about 1 day). It also needs turso 0.9.0 stable, which is outside our control and has no date yet; I will check crates.io each day and report. If it is out by 12-23, 0.1.0 is about 12-24.
