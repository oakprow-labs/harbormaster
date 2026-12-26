# 114. A new crate's first publish uses a token and an approval

Status: accepted, 2026-12-26.

## Context
`release.yml` publishes with [trusted publishing](https://crates.io/docs/trusted-publishing) ([ADR 0037](0037-trusted-publishing.md)). That needs a crate that already exists: the [crates.io publish code](https://github.com/rust-lang/crates.io/blob/main/src/controllers/krate/publish.rs) refuses a trusted publishing token for a new name, and [RFC 3691](https://rust-lang.github.io/rfcs/3691-trusted-publishing-cratesio.html) leaves first publishes to API tokens. So a new crate needs a token once.

Two facts about GitHub shape the design. A job that names a missing environment [creates it with no protection](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments). And an organisation or repository secret is [readable by workflows of anyone with write access](https://docs.github.com/en/actions/reference/security/secure-use), whatever any environment says.

## Decision
- A separate workflow, `first-publish.yml`, run by hand with one crate name, publishes that crate only if crates.io answers 404 for it. Every later version goes through `release.yml`.
- The upload job runs on the environment `crates-io-first-publish`: the owner as only required reviewer, deployments from the branch `main` only. The owner makes it by hand.
- A job that does not name the environment reads it through the API first and fails unless it is set up that way. The upload job reads it again, because a re-run of failed jobs skips the first job.
- The workflow reads `secrets.CARGO_REGISTRY_TOKEN` in the upload step only. We advise storing it as a secret of that environment, with the `publish-new` scope only ([token scopes](https://rust-lang.github.io/rfcs/2947-crates-io-token-scopes.html)).
- The package is built by `cargo publish --dry-run --locked` in a job without the secret. The upload uses [`--no-verify`](https://doc.rust-lang.org/cargo/commands/cargo-publish.html), so no build script runs beside the token.
- CI is proved by a successful `ci.yml` run for a push of the commit to `main`.
- The checks are in `scripts/first_publish.py`, with tests that the workflow runs before it uses the script.
- The file is self-contained, so that the same file can be copied to other repositories.

## Rejected
The reasons are the author's own unless a source is linked.
- Publishing the first version from a laptop: already rejected in [ADR 0029](0029-release-workflow.md).
- Adding the token to `release.yml`: a second way to publish existing crates, which ADR 0037 removed.
- The `crates-io` environment: it allows only `v*` tags ([ADR 0036](0036-publish-on-the-crates-io-environment.md)).
- One reusable workflow called from each repository: the token would pass through code held in another repository.
- Relying on the environment being there: GitHub makes a missing one without protection.
- Building in the upload step: build scripts would see the token.

## Consequences
- The approval protects the token only if the token is an environment secret. With an organisation or repository secret it protects only runs of this file as it is on `main`.
- The checks in the file can be removed on another branch. The environment's `main` rule, set on the server, is what stops that branch from using the environment.
- An administrator can change the environment between the check and the approval.
- `release.yml` publishes the whole workspace, so a new crate needs its first publish and trusted publisher before the next tag ([RELEASING.md](../RELEASING.md)).
- CI does not run the script's tests until `ci.yml` is changed to.
- ADR 0037 says the organisation token can be deleted. A first publish needs a token again, best kept as above.

Revisit: if crates.io lets trusted publishing create a crate (RFC 3691 names this as a possible later step), remove `first-publish.yml`, the two `scripts/first_publish` files, the environment and the token.
