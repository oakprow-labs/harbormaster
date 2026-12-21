# 0014. Progress states and score follow rcad-kernel

Status: accepted, 2026-12-20 (changes the scoring in ADR 0010)

## Context
The progress score said 54% with everything in 0.1.0 built and tested, because ADR 0010 called a row verified only when it was "tested and reviewed" and capped unreviewed rows at 50%. GP expected the score to show how much is checked by tests and works, as in rcad-kernel (2026-12-20).

## Decision
- States and weights are rcad-kernel's: verified 1, unchecked ½, partial ¼, broken and missing 0. The definitions are copied from rcad-kernel (verified: a test against an independent reference such as a closed-form value, exact arithmetic or values worked by hand; unchecked: the tests only check the code against itself).
- The overall score is the mean of the areas' means, so every area counts the same, as in rcad-kernel.
- `peer-checked` is dropped. It came from voco-rs and has no rcad-kernel counterpart.
- Each row of `docs/PROGRESS.md` has an Evidence column naming the tests it rests on. A row moved only where a named test measures it; where one does not, it stays unchecked, with the reason.
- Rejected: leaving "reviewed" as the bar. The advisor review is a separate step (P11), not a state.

## Consequences
The score went from 54% to 80% (crewlog 90%, harbormaster 100%, docs 50%). Four rows stay unchecked: the Turso retry loop (no test makes a statement return `Busy`), Postgres through `connect` (only the dead-server error is tested), and the two docs rows. The first two are the next tests worth writing. Revisit: if rcad-kernel changes its states, change these to match.


Edit (2026-12-20): Each row of `docs/PROGRESS.md` now has a Release column, and the page declares the next release on a `Next release: X.Y.Z` line. The script draws two maps: the declared release, and every row. Rejected: inferring the next release as the lowest one with a row not verified. The docs rows stay `unchecked` for good, so the map would never move past 0.1.0, and 0.1.0 waits on turso going stable, which no row measures. Relaxing the rule to ignore `unchecked` would jump to 0.2.0 before 0.1.0 ships. Revisit: if a release's readiness can be measured from rows, infer it; the change is `next_release` in `scripts/progress_map.py`. The layout and badge are ported from rcad-kernel's generator (`crates/topology/tests/progress_map.rs`); the squarified treemap is from Bruls, Huizing and van Wijk, 2000.
