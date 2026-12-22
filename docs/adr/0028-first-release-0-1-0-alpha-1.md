# 0028. First release: 0.1.0-alpha.1, published as an experiment

Status: proposed, 2026-12-21 (GP asked for an experimental early alpha for people to test, not a placeholder). Its plan for later versions is replaced by [ADR 0054](0054-release-order.md), 2026-12-22.

## Context
ADR 0017 held `0.1.0` until turso 0.9.0 is stable. GP chose to publish an alpha now. The four crates are `crewlog`, `harbormaster`, `harbormaster-client` and `harbormaster-mcp`; their names were free on crates.io on 2026-12-21. A dry-run (`cargo publish --workspace --dry-run`) passes, but crates.io also requires a description, which two crates lacked.

## Decision
- One version for the four crates: `0.1.0-alpha.1`. Cargo and crates.io accept it, and a user must name it (`--version`, `@0.1.0-alpha.1`) to get it, which suits an alpha. `0.1.0` still waits for turso 0.9.0 stable; moving the pin later is `0.1.1` at the earliest, because no turso type is public.
- `publish = false` is removed from the workspace and the crates. The publish itself is still GP's explicit yes, in dependency order: `crewlog`, `harbormaster`, `harbormaster-client`, `harbormaster-mcp`.
- Metadata: description, repository, readme, keywords, categories and `rust-version` on every crate, inherited from the workspace where it is shared.
- `rust-version = "1.95"` is the highest minimum Rust version declared by any dependency (`generator`); CI builds only on current stable, so we have not built on 1.95 itself.
- The name `harbormaster` is kept (GP, 2026-12-21) although `cargo-harbormaster`, a Phabricator CI exporter, exists on crates.io; descriptions and keywords (agents, ai, memory, coordination, mcp) say what ours is. Free-ness of plain `harbormaster` is re-checked right before publish.
- The README gets an Install section with the commands, and says it is an alpha.

## Rejected
- Waiting for turso 0.9.0 stable: no date, and GP wants people testing now.
- A placeholder or name reservation: GP wants a real, usable release.
- `0.1.0-rc.2`: a release candidate promises a near-final shape; alpha says what this is.

Revisit: when turso 0.9.0 is stable, publish `0.1.0` or `0.1.1` on it; the change is the pin, the version and the README line.
