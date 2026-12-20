# 0003. Pin turso 0.9.0-pre.10, not 0.8.4

Status: accepted, 2026-12-20 (supersedes the first draft, which chose 0.8.4)

## Context
On crates.io (2026-12-20) `turso` 0.8.4 is the newest stable release and 0.9.0-pre.10 the newest pre-release; both are MIT. 0.8.4 does not compile on the current stable compiler (rustc 1.100.1): `turso_core` fails with a type mismatch in `index_method/fts/directory.rs` (`DynVec::new_in` expects `Global`). 0.9.0-pre.10 builds cleanly (cold build 76 s).

## Decision
Pin `turso = "=0.9.0-pre.10"`. Rejected: 0.8.4 (does not build), and pinning an older compiler (every contributor would need it).

## Consequences
We depend on a pre-release, so its API may change before 0.9; the exact pin stops silent upgrades. Move to 0.9 stable when it ships; if 0.8.x gets a fix first, either works.
