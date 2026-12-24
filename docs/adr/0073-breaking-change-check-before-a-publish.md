# 0073. List breaking changes before a publish

Status: proposed, 2026-12-23; the workflow needs the owner's approval.

## Context
Nothing compares the public Rust API of our four crates with the last published version, and a publish cannot be undone. [cargo-semver-checks](https://github.com/obi1kenobi/cargo-semver-checks) does that. Everything published so far is an alpha: `0.1.0-alpha.1` and `0.2.0-alpha.1`.

How version 0.52.0 treats alphas, read from its source:
- Its baseline is the highest normal version that is not above ours and not yanked. If there is none, it is the highest pre-release ([`choose_baseline_version`](https://github.com/obi1kenobi/cargo-semver-checks/blob/v0.52.0/src/rustdoc_gen.rs)). So it does compare our alphas.
- From the two version numbers it works out what may change, and skips every check that the step allows. Between alphas of one version, from an alpha to its final release, and with a higher `x` in `x.y.z` or `y` in `0.y.z`, that is everything: it runs no checks and exits 0 ([`classify_minimum_semver_version_change`](https://github.com/obi1kenobi/cargo-semver-checks/blob/v0.52.0/src/check_release.rs)).
- So it would say nothing on any step in our release order ([ADR 0054](0054-release-order.md)), nor on a final `0.2.0`. It first checks something on a patch release after a normal one, such as `0.2.0` to `0.2.1`.

The rules allow those breaks ([semver](https://semver.org/) items 4 and 9, [Cargo](https://doc.rust-lang.org/cargo/reference/semver.html)), but users still meet them: a requirement on `0.2.0-alpha.1` also accepts a later alpha of `0.2.0` and `0.2.0` itself ([Cargo](https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html)).

## Decision
- A new workflow, `semver.yml`, runs on a `v*` tag, the same event that starts `release.yml`, and by hand with an optional `baseline` version. It does not run on pull requests.
- It always runs `cargo semver-checks --release-type minor`, which lists breaking changes whatever the version numbers say. If it finds any, a second run without that option says whether the version numbers allow them. The rules for versions stay the tool's; we write none.
- Allowed breaks give a warning and a green run. Breaks that are not allowed, a check that could not run, and a tag compared with itself (already published) give a red run. The result is on the run's page.
- The run does not hold back a publish. `release.yml` is unchanged, and GP reads the result before he approves the `crates-io` environment. The useful run is the one by hand on `main`, before the tag. The steps are in [RELEASING.md](../RELEASING.md).
- The tool is installed at a fixed version by `taiki-e/install-action`, which CI already uses and which [checks the download against a checksum](https://github.com/taiki-e/install-action/blob/796b71f44efba433c90f3fb578eeb2fc2e0c364c/manifests/cargo-semver-checks.json). `fallback: none` stops it from getting the tool any other way. The job can only read the repository and uses no secret.
- Licence: the tool is [Apache-2.0 or MIT](https://github.com/obi1kenobi/cargo-semver-checks/blob/v0.52.0/Cargo.toml) and runs in CI only.

## Rejected
The reasons are the author's own unless a source is linked.
- The tool with its own rules only: it would pass on every planned release without checking anything.
- Failing on every break: we break things between alphas on purpose.
- Running on every pull request: the same reason, and a break only counts when it is published.
- A job in `release.yml` that `publish` waits for. It is the stronger form, since nobody could approve too early, but it changes the workflow that publishes. It can still be done later.
- `obi1kenobi/cargo-semver-checks-action`: one more third-party action, and it [downloads the tool without a checksum check](https://github.com/obi1kenobi/cargo-semver-checks-action/blob/v2.10/src/main.ts).

## Consequences
- Not run yet: a [manual run needs the file on the default branch](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#workflow_dispatch). Until then it is unknown whether our crates and their dependencies build under the tool, and how long it takes. The limit is 60 minutes.
- The tool sees only the Rust API, and [not every break in it](https://github.com/obi1kenobi/cargo-semver-checks/blob/v0.52.0/README.md#will-cargo-semver-checks-catch-every-semver-violation).
- It reads rustdoc's JSON output, whose format changes with Rust. A new stable Rust can make the run red until the version in the workflow is raised ([README](https://github.com/obi1kenobi/cargo-semver-checks/blob/v0.52.0/README.md#what-rust-versions-does-cargo-semver-checks-support)).
- A crate that has never been published has no baseline, so the first release with a new crate is red.

Revisit: once a normal version is published, decide whether a red run should stop the publish; that is the job in `release.yml` above.
