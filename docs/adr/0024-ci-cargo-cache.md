# 0024. Cache cargo in CI

Status: accepted (provisional until GP approves the workflow change), 2026-12-21.

## Context
Every CI run built all dependencies from nothing. Measured on the last green run of PR #24 (run 50712964960, GitHub-hosted `ubuntu-latest`): each of the two matrix jobs took about 6 minutes (18.7: 5 m 59 s, 19.0: 6 m 17 s), of which `cargo clippy` took about 1 m 50 s and `cargo test` about 3 m 40 s, nearly all of it compiling turso, sqlx and tokio. The stacked PRs (#25, #26) wait that long on every push.

## Decision
Add `actions/cache` (version 6.1.0, pinned by commit SHA like `actions/checkout`; MIT licence, read from the repository's licence file on 2026-12-21) before the toolchain step, caching `~/.cargo/registry/index`, `~/.cargo/registry/cache`, `~/.cargo/git/db` and `target`, keyed on the `Cargo.lock` hash with a fallback to the newest cache of the same OS. Set `CARGO_INCREMENTAL=0`, the usual CI setting, because incremental data only makes the cache bigger. GitHub-hosted runners only; nothing else in the workflow changes.

Rejected: `Swatinem/rust-cache`, which prunes the cache better but is LGPL-3.0 (GitHub's licence detection and the licence file agree), and the licence rule excludes LGPL even for tooling. Rejected: `sccache`, an install that needs GP's OK and a storage backend. Rejected: caching only the registry, which saves downloads but not the compile time that dominates.

Limits: the two matrix jobs build the same code, so both write the same key and the second save is skipped (harmless). A cache is only saved by a job that succeeds. Caches are read from the PR's own branch and from the default branch, so a stack on a feature branch warms up on its own second push. The repository cache limit is 10 GB; if `target` grows near it, restrict the cached paths.

Revisit: if the cache stays cold or grows too large, drop it by reverting the workflow lines; nothing else depends on it. This changes `.github/workflows/ci.yml`, which GP approves.

Edit (2026-12-21): GP clarified the licence rule: a copyleft tool used only in CI, referenced by the workflow and never linked, copied or shipped with our code, counts as a workflow tool and is fine, as in rcad-kernel and voco-rs. That removes the reason given above for rejecting `Swatinem/rust-cache` (it is LGPL-3.0, but only the workflow uses it). It is now used, pinned by SHA at v2.9.3, so harbormaster's cache matches the other two repositories. `actions/cache` is no longer used here; it was the choice before the clarification. `CARGO_INCREMENTAL=0` is dropped because `rust-cache` handles incremental state itself. See ADR 0025 (workflow in PR #29).
