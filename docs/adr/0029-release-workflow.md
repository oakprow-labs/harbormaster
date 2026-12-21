# 0029. Publish from GitHub on a version tag

Status: proposed, 2026-12-21 (GP: publish from GitHub, not from a laptop)

## Context
GP made a crates.io token for the org (publish-new and publish-update only, limited to the crate-name patterns we use, expiring 2027-03-20) and stored it as the secret `CARGO_REGISTRY_TOKEN`. harbormaster is private, so the secret is set on this repository under the same name. A publish cannot be undone: a yanked version is only hidden and the name stays taken.

## Decision
- `.github/workflows/release.yml` runs on a `v*` tag push, and by hand with `dry_run` on (the default) to package every crate without uploading.
- The `verify` job refuses unless the tag equals `v<crate version>`, the tagged commit is on `main`, and `ci.yml` finished successfully on that exact commit.
- The `publish` job runs in the GitHub environment `crates-io` and runs `cargo publish --workspace`, which publishes in dependency order (crewlog, harbormaster, harbormaster-client, harbormaster-mcp) and waits for the index between crates. The token is passed only as `CARGO_REGISTRY_TOKEN` to that one step and is never printed.
- Gate: GP pushes the tag, and only after his explicit yes. If this repository's plan allows required reviewers on the `crates-io` environment, GP is the reviewer; if not, the tag is the only gate and the environment is a name only.

## Rejected
- Publishing from a laptop: the token would live on a person's machine, and the steps would not be recorded.
- Publishing on every merge to main: a publish needs a deliberate yes and a version.
- Trusted publishing now: the trusted publishers must be added on crates.io first, which needs the crates to exist. Option for later (GP named it): after the first release, add `rust-lang/crates-io-auth-action` with `id-token: write` on the publish job and drop the stored token; the change is the publish step's `env` and one `permissions` line.

Revisit: switch to trusted publishing after the first release; the workflow change is the one step named above.
