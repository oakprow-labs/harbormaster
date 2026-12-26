# 0029. Publish from GitHub on a version tag

Status: proposed, 2026-12-21 (GP: publish from GitHub, not from a laptop)

## Context
GP made a crates.io token for the org (publish-new and publish-update only, limited to the crate-name patterns we use, expiring 2027-03-20) and stored it as the secret `CARGO_REGISTRY_TOKEN`. harbormaster is private, so the secret is set on this repository under the same name. A publish cannot be undone: a yanked version is only hidden and the name stays taken.

## Decision
- `.github/workflows/release.yml` runs on a `v*` tag push, and by hand to package every crate without uploading: a manual run is always a dry-run and can never publish, whoever starts it.
- The `verify` job refuses unless the tag equals `v<crate version>`, the tagged commit is on `main`, and `ci.yml` finished successfully on that exact commit.
- The `publish` job runs `cargo publish --workspace`, which publishes in dependency order (crewlog, harbormaster, harbormaster-client, harbormaster-mcp) and waits for the index between crates. The token is passed only as `CARGO_REGISTRY_TOKEN` to that one step and is never printed.
- Gate: the tag. GP pushes it, and only after his explicit yes; the upload step runs only for a tag push. No GitHub environment is used: required reviewers on a private repository depend on the plan, and a missing feature could stop the job. If the plan allows it, an environment with GP as reviewer can be added later as a second gate (one `environment:` line on the publish job).

## Rejected
- Publishing from a laptop: the token would live on a person's machine, and the steps would not be recorded.
- Publishing on every merge to main: a publish needs a deliberate yes and a version.
- Trusted publishing now: the trusted publishers must be added on crates.io first, which needs the crates to exist. Option for later (GP named it): after the first release, add `rust-lang/crates-io-auth-action` with `id-token: write` on the publish job and drop the stored token; the change is the publish step's `env` and one `permissions` line.

Revisit: switch to trusted publishing after the first release; the workflow change is the one step named above.

Edit (2026-12-21): the repository is public and has a `crates-io` environment (GP as required reviewer, deployments limited to tags `v*`), so the publish job now runs on it; see ADR 0036.

Edit (2026-12-21): the first release is published, so the trusted-publishing option above is taken up in ADR 0037.

Edit (2026-12-23): a `v*` tag now also starts `semver.yml`, which lists breaking changes and which this workflow does not wait for; see ADR 0073. The release steps are in [RELEASING.md](../RELEASING.md).

Edit (2026-12-26): PR #PRNUM. A tag now runs the dry run too, before the publish job can start. A manual run still never publishes.
