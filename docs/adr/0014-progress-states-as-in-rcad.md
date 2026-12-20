# 0014. Progress states and score follow rcad-kernel

Status: accepted, 2026-12-20 (changes the scoring in ADR 0010)

## Context
The progress score said 54% with everything in 0.1.0 built and tested, because ADR 0010 called a row verified only when it was "tested and reviewed" and capped unreviewed rows at 50%. GP expected the score to show how much is checked by tests and works, as in rcad-kernel (2026-12-20).

## Decision
- States and weights are rcad-kernel's: verified 1, unchecked ½, partial ¼, broken and missing 0. Verified means a test checks the feature against an independent reference (hand-worked values, an on-disk measure, a real database engine); unchecked means the code exists but no test measures it or it is only checked against itself.
- The overall score is the mean of the areas' means, so every area counts the same, as in rcad-kernel.
- `peer-checked` is dropped. It came from voco-rs and has no rcad-kernel counterpart.
- Each row of `docs/PROGRESS.md` has an Evidence column naming the tests it rests on. A row moved only where a named test measures it; where one does not, it stays unchecked, with the reason.
- Rejected: leaving "reviewed" as the bar. The advisor review is a separate step (P11), not a state.

## Consequences
The score went from 54% to 80% (crewlog 90%, harbormaster 100%, docs 50%). Four rows stay unchecked: the Turso retry loop (no test makes a statement return `Busy`), Postgres through `connect` (only the dead-server error is tested), and the two docs rows. The first two are the next tests worth writing. Revisit: if rcad-kernel changes its states, change these to match.
