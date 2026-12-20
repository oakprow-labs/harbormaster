# 0003. Start from turso 0.8.4, not 0.9

Status: accepted, 2026-12-20

## Context
On crates.io (2026-12-20) `turso` 0.8.4 is the newest stable release and 0.9.0-pre.10 the newest pre-release. Both are MIT. `sqlx` 0.9.1 is stable.

## Decision
Use `turso` 0.8.4. Rejected: the 0.9 pre-release, which may change its API before release.

## Consequences
Move to 0.9 once it is stable; the change is one version line plus whatever the API break needs.
