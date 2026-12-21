# 0025. CI layout like rcad-kernel and voco-rs, with a deny job

Status: accepted, 2026-12-21 (workflow change awaits GP's approval in PR #29). GP asked for harbormaster's checks to run in parallel in each PR "like rcad, voco", and then for the deny job, `Swatinem/rust-cache` and the same `deny.toml`.

## Context
harbormaster's CI was one job that ran the progress checks, fmt, clippy and the tests in turn, for each of two Postgres versions. A warm run took 3 to 4 minutes (ADR 0024). rcad-kernel and voco-rs split the work into `changes`, `check`, `test`, `deny` and one `gate` job, and their `ci.yml` files were read on 2026-12-21 to copy the conventions.

## Decision
- Jobs: `changes` (a docs-only PR skips the tests), `check` (progress-map tests and check, fmt, clippy; no database), `test (postgres 18.7)` and `test (postgres 19.0)` in parallel, `deny`, and `gate`, the one check to require. `gate` passes only when every needed job succeeded or the tests were skipped as docs-only, and fails closed on a changed needs list, as in the other two. Pinned SHAs for checkout, `dtolnay/rust-toolchain`, `Swatinem/rust-cache` v2.9.3 and `cargo-deny-action` v2.1.5 are the same as theirs. Debug info is `line-tables-only`.
- `deny.toml` is rcad-kernel's (same allow list: MIT, Apache-2.0, Apache-2.0 WITH LLVM-exception, BSD-2-Clause, BSD-3-Clause, ISC, Unicode-3.0, Zlib; `private = { ignore = true }`, `wildcards = "deny"`, crates.io only). It enforces the licence rule on dependencies. The two path dev-dependencies that had no version now carry one, because `wildcards = "deny"` would reject them.
- Required checks change from `check (18.7)` and `check (19.0)` to `gate` (GP's rulesets; I cannot read them from here).

Differences kept, and why: no `merge_group` or merge queue (rulesets and queues are not available on this private plan); when the repository is public they are turned on and the workflow matched to the other two. No `aws/**` push runs (nothing pushes without a PR). No nightly, platform or release jobs yet. Plain `cargo test --workspace`, not nextest, and no opt-level 1: the tests need a Postgres service and take about 80 s warm. Tests are not split by crate: the workspace builds as one unit, so another split only adds a cache restore.

Rejected: inventing a harbormaster-specific layout (two layouts to maintain; GP asked for the same one); requiring the `test` and `check` jobs by name instead of one `gate` (a job skipped after a failed need counts as passed to GitHub, so that can pass with tests that never ran).

First run of `deny` (run 50718296359, `cargo-deny-action` v2.1.5): `bans ok, licenses ok, sources ok`, with the allow list unchanged from rcad-kernel's, so no dependency needed a quiet exception. It warns that `cfg_block 0.1.1` (a turso_core dependency) has no licence field in its manifest; cargo-deny read its licence from the file in the crate and accepted it. It also warns about duplicate versions of 19 crates (windows-sys, rand, getrandom, syn and others, all pulled in by turso and sqlx), which `multiple-versions = "warn"` allows, as in rcad-kernel. Neither warning is a failure; a duplicate-version warning is worth rechecking when turso 0.9.0 stable replaces the pre-release pin.

Revisit: when the repository goes public, add `merge_group` and the merge-queue jobs from rcad-kernel's `ci.yml`; if `gate` ever hides a failure, require the jobs by name as well.
