# 0010. Progress map and README

Status: accepted, 2026-12-20

## Context
GP wants to see progress in the README the way voco-rs shows it: a score, a treemap of features by state, a "Current focus" line and a roadmap.

## Decision
- `scripts/progress_map.py` (Python standard library only) reads the table in `docs/PROGRESS.md` and writes `docs/progress/map-light.svg`, `map-dark.svg` and `score.svg`. The score weights verified 100, unchecked 50, partial 25, broken and missing 0, and takes the mean of the areas (GP, 2026-12-20: same meaning as rcad-kernel; the peer-checked state is gone, see ADR 0014). Unit tests are in `scripts/test_progress_map.py`.
- CI runs the tests and `scripts/progress_map.py --check`, so a PR that changes PROGRESS.md without regenerating the SVGs fails. Rejected: a Rust generator like voco-rs's (a Rust test crate for one image is more than this needs yet), and committing hand-edited SVGs (they drift).
- The roadmap is a Mermaid flowchart written by hand in the README from the plan's items; it is updated in the PR that ticks a plan item. Rejected: generating it, until the plan has dependencies worth parsing.
- The footer is the Oakprow footer without a `TRADEMARKS.md` link, because harbormaster has no such file (GP: no licence, nothing).

## Consequences
The SVGs have been checked as well-formed XML but not looked at in a browser: this box has none. Revisit: if the layout looks wrong on GitHub, adjust `map_svg`.

Edit (2026-12-27): the footer now links `TRADEMARKS.md`, which the repository has since [PR PRNUM](PRNUM-trademark-note-for-both-licences.md).
