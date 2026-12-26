# 0037. Publish with crates.io trusted publishing

Status: proposed, 2026-12-21 (needs GP to add a trusted publisher on each crate before the next release)

## Context
ADR 0029 published with a stored token and named trusted publishing as the next step once the crates existed. They do now (0.1.0-alpha.1). Trusted publishing swaps the stored secret for a short-lived token that crates.io issues to a workflow run it recognises.

## Decision
The publish job (still tag-only, still on the `crates-io` environment, so GP's approval stays the gate) gets `id-token: write` and a `rust-lang/crates-io-auth-action` step (v1.0.6, pinned by SHA; MIT or Apache-2.0) whose output token is passed to `cargo publish --workspace`. The action revokes the token when the job ends. No secret is read by the workflow, so `CARGO_REGISTRY_TOKEN` can be deleted from the organisation once a release has gone through this way.

Each of the four crates needs a trusted publisher on crates.io: repository owner `oakprow-labs`, repository `harbormaster`, workflow file `release.yml`, environment `crates-io`.

## Rejected
- Keeping the stored token as well: a second way to publish defeats the point.
- Dropping the environment because the token is short-lived: the environment is the human approval.

Revisit: if a release fails at the auth step, check the four publisher entries first; the fix is on crates.io, not in the workflow.

Edit (2026-12-26): a crate that is not on crates.io yet still needs a token for its first publish. See ADR 0PRNUM.
