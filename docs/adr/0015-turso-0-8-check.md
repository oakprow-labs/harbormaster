# 0015. Checked: does crewlog work on turso 0.8.4?

Status: accepted, 2026-12-20 (adds to ADR 0003)

## Context
GP asked whether harbormaster could ship on the stable turso 0.8.4 now, using an older Rust compiler, instead of waiting for 0.9.0.

## What was checked
- **Compiler.** turso 0.8.4 does not build on rustc 1.100.1 (ADR 0003). It does build on rustc 1.97.1 and 1.99.1. Our other dependencies need at least rustc 1.94 (sqlx 0.9.1), so the compiler window is 1.94 up to 1.99; rustc 1.88, the toolchain turso itself pins in its repository, is too old for sqlx and others.
- **Code.** With the pin changed to `=0.8.4` and nothing else, crewlog and harbormaster compile on 1.99.1 and the whole workspace test suite passes (Postgres tests skipped), including the MVCC, retry and checkpoint tests. The same source compiled against both versions without changes.
- **Files.** A database written by one version and opened by the other gave all 20 notes back, in both directions, in plain WAL and in MVCC mode, with and without a checkpoint. This is one small test on a scratch copy, not a compatibility guarantee. Turso's documentation says SQLite file formats are supported, and a database written with MVCC but opened without it does not show its changes until checkpointed; it does not document MVCC log compatibility between versions.

## Decision
Stay on `=0.9.0-pre.10`. Rejected: shipping `0.1.0` on 0.8.4. A library that only builds on rustc 1.94 to 1.99 stops building for anyone on the current stable compiler, and we would have to pin a toolchain for every contributor and every user. Rejected: a feature flag for 0.8 next to 0.9: it doubles the test matrix and keeps the compiler ceiling.

## Consequences
`0.1.0` still waits for turso 0.9.0 stable. If that drags on, the pre-release pin stays and `0.1.0-rc.N` is what we ship to ourselves. Revisit: if turso publishes an 0.8.5 that builds on current stable, shipping on it becomes a choice again; the swap is one line in `crates/crewlog/Cargo.toml`.

Sources: [turso on crates.io](https://crates.io/crates/turso/versions) (0.8.4 on 2026-11-20, 0.9.0-pre.10 on 2026-12-14, both MIT, read through the crates.io API on 2026-12-20); [turso repository](https://github.com/tursodatabase/turso) (`rust-toolchain.toml`, `docs/manual.md`, `COMPAT.md`); our own builds on rustc 1.97.1 and 1.99.1.
