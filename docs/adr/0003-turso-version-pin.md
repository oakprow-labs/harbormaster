# 0003. Pin turso 0.9.0-pre.10, not 0.8.4

Status: accepted, 2026-12-20 (supersedes the first draft, which chose 0.8.4)

## Context
On crates.io (2026-12-20) `turso` 0.8.4 is the newest stable release and 0.9.0-pre.10 the newest pre-release; both are MIT. 0.8.4 does not compile on the current stable compiler (rustc 1.100.1): `turso_core` fails with a type mismatch in `index_method/fts/directory.rs` (`DynVec::new_in` expects `Global`). 0.9.0-pre.10 builds cleanly (cold build 76 s).

## Decision
Pin `turso = "=0.9.0-pre.10"`. Rejected: 0.8.4 (does not build), and pinning an older compiler (every contributor would need it).

## Consequences
We depend on a pre-release, so its API may change before 0.9; the exact pin stops silent upgrades. Move to 0.9 stable when it ships; if 0.8.x gets a fix first, either works.

## Tracking and versioning (GP, 2026-12-20)
- Keep up with the newest turso 0.9 pre-release: each bump is its own small PR that changes the exact pin and reruns the tests.
- crewlog stays `0.0.x` while the Store trait settles. Once the backends work on a pre-release it becomes `0.1.0-rc.N`, with N rising as the pin moves. `0.1.0` is cut only after turso 0.9.0 is stable and the pin is on it.
- Nothing is published. Publishing waits for GP's licence pick and his yes.

Edit (2026-12-20): ADR 0015 checked 0.8.4 on older compilers (it builds on rustc 1.97 and 1.99, not 1.100) and the pin stays on 0.9.0-pre.10.
