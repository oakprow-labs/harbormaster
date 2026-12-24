# Releasing

How a version of `crewlog`, `harbormaster`, `harbormaster-client` and `harbormaster-mcp` gets to crates.io. Tags and publishing wait for GP each time. A publish cannot be undone: a yanked version is only hidden.

1. **Raise the version** in a PR: `version` in the root `Cargo.toml`, the exact pins between our crates (`=X.Y.Z`), the release notes `docs/release-X.Y.Z.md`, and the "Next release" line in [PROGRESS.md](PROGRESS.md) if it changes.
2. **Dry run.** Once that commit is on `main` and CI is green on it, run the `Release` workflow by hand on `main`. It packages every crate and uploads nothing.
3. **Breaking changes.** Run the `Semver` workflow by hand on `main` and read the result (below). Do it before the tag, while the version can still change.
4. **Tag.** GP pushes the tag `vX.Y.Z` on that commit. It starts `Release` and `Semver`.
5. **Approve.** `Release` waits for GP's approval of the `crates-io` environment. It does not wait for `Semver`, so wait for that run to end and read it before approving. After the approval `Release` publishes the four crates in order.

The checks around the tag are in [ADR 0029](adr/0029-release-workflow.md) and [ADR 0036](adr/0036-publish-on-the-crates-io-environment.md).

## The breaking-change check
`Semver` runs [cargo-semver-checks](https://github.com/obi1kenobi/cargo-semver-checks) on the four crates and compares each with its last published version: the highest normal one that is not above ours or, while there is none, the highest pre-release. To compare with another version, give it as `baseline` when you run it by hand, for example `0.1.0-alpha.1`.

| Result | Meaning |
|---|---|
| Green, "No breaking changes found" | The tool found none. |
| Green with a warning, "Breaking changes found" | The version numbers allow them. Check that the release notes name every one. |
| Red, "the version numbers do not allow them" | Raise the version further or undo the change. |
| Red, "could not run" | Breaking changes are unknown. The log says why; a crate that was never published is one reason. |
| Red, "compared with itself" | The version is already on crates.io, so nothing was checked. Run it by hand with an older `baseline`. |
| A notice, "has the same number as this commit" | A run by hand before the version was raised. If nothing changed since that version, nothing was compared. Run it again once the version is raised. |

**Alphas.** Anything may change between alphas of one version, from an alpha to its final release, and with a higher `x` in `x.y.z` or `y` in `0.y.z`. By its own rules the tool then checks nothing and passes. That covers every step in our [release order](adr/0054-release-order.md), so on its own it would not become useful at `0.2.0` either, only at the first patch release after a normal one, such as `0.2.0` to `0.2.1`. The workflow therefore always asks for the list of breaking changes, and is useful between alphas too. Where the version numbers allow a break it warns. Where they do not, it goes red: on a patch release after a normal one and, from `1.0.0` on, on a minor one too.

**What it does not see.** Only the public Rust API is compared: not the wire format, the database, the command lines or the MCP tools. The tool also misses some breaks in Rust, among them a changed type of a field or a function parameter ([its own list](https://github.com/obi1kenobi/cargo-semver-checks/blob/v0.52.0/README.md#will-cargo-semver-checks-catch-every-semver-violation)). "What breaks" in the release notes is still written by hand.

Why it is set up this way: [ADR 0073](adr/0073-breaking-change-check-before-a-publish.md).
