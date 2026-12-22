# 0017. Turso 0.9 policy and our own version numbers

Status: accepted, 2026-12-20 (GP decided both points). Its release versions are replaced by [ADR 0054](0054-release-order.md), 2026-12-22.

## Context
ADR 0015 showed that supporting turso 0.8.4 would cap the Rust compiler at 1.99 and break current stable. GP then decided how the two crates relate to turso's releases.

## Decision
1. **Track turso 0.9 and later; no 0.8 support.** The pin follows turso 0.9 pre-releases. Both crates stay release candidates (`0.1.0-rc.N`) until turso 0.9.0 is stable, and the README says so. Parity with turso 0.9 and later is kept: pin moves go in small PRs.
2. **Our own version numbers.** harbormaster and crewlog follow semver for their own API; they do not copy turso's numbers. `0.1.0` ships once turso 0.9.0 is stable (the licence is set by ADR 0020); after that, versions follow our own changes. The README states the supported turso version ("built on turso 0.9.x") and is updated whenever the pin moves.
3. **Audience.** The pre-release pin is fine for a developer tool people try on their own machine; it is not for production use yet.

## Rejected
- A 0.8 build, or a feature flag for it (ADR 0015).
- Matching turso's version numbers: a crewlog breaking change, such as leases changing `claim_task`, would have to wait for turso to bump, and a turso bump would force a crewlog bump with nothing of ours changed (author's own reasoning; no outside source).

Revisit: if turso's stable release slips for months, ship `0.1.0` on a documented pre-release pin; the change is the version and README line.

Edit (2026-12-21): GP chose to release `0.1.0` as an alpha on the pre-release pin instead of waiting for turso 0.9.0 stable, so the Revisit condition above is taken up now rather than after months. The README says the project is alpha, not for production, and that the database file format is not guaranteed across turso releases. Moving the pin to stable later changes no public type (no turso type appears in either crate's public API), so it ships as `0.1.1`. The dry-run publish and a check of turso's file-format changes are still to be done before any publish, which waits for GP's explicit yes.
