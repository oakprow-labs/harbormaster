# Releasing

How a version of `crewlog`, `harbormaster`, `harbormaster-client` and `harbormaster-mcp` gets to crates.io. Tags and publishing wait for GP each time. A publish cannot be undone: a yanked version is only hidden.

1. **Raise the version** in a PR: `version` in the root `Cargo.toml`, the exact pins between our crates (`=X.Y.Z`), the release notes `docs/release-X.Y.Z.md`, and the "Next release" line in [PROGRESS.md](PROGRESS.md) if it changes.
2. **Dry run.** Once that commit is on `main` and CI is green on it, run the `Release` workflow by hand on `main`. It packages and builds every crate and uploads nothing. The tag does the same again (step 5); this early run finds a fault while there is no tag yet.
3. **Breaking changes.** Run the `Semver` workflow by hand on `main` and read the result (below). Do it before the tag, while the version can still change.
4. **Tag.** GP pushes the tag `vX.Y.Z` on that commit. It starts `Release` and `Semver`.
5. **Approve.** `Release` does the dry run again on the tag. Only if it passes does it wait for GP's approval of the `crates-io` environment; until it passes, nothing can be published from that run. It does not wait for `Semver`, so wait for that run to end and read it before approving. After the approval `Release` publishes the four crates in order. If that stops half way, look on crates.io before anything else: cargo refuses to publish the workspace once one of its crates has that version, although the dry run only warns, so running it again does not finish the job.
6. **Check the release page.** After the publish, `Release` attaches the programs (below). If the page was a draft made by the workflow, write its text and click **Publish release**.

The checks around the tag are in [ADR 0029](adr/0029-release-workflow.md) and [ADR 0036](adr/0036-publish-on-the-crates-io-environment.md).

## Programs on the release page
From `0.2.0-alpha.3` on, a release has `harbormaster` and `harbormaster-mcp` ready to run on Linux x86-64 (glibc 2.34 or newer): one `.tar.gz` and its `.sha256` file. The workflow also builds them for Linux on Arm (the same) and for Windows x86-64 (a `.zip`), which no release has carried yet ([ADR 0198](adr/0198-programs-for-windows-and-linux-on-arm.md)). There are none for Mac.

- **Build.** On a tag, the `binaries` job runs [binaries.yml](../.github/workflows/binaries.yml) once `verify` has passed, beside the dry run and the publish. For each system it builds the tagged commit (on Linux in an AlmaLinux 9 container), writes the licence texts of the linked crates, packs the archive, unpacks it and passes a note through both programs. It may only read.
- **Attach.** Only after the publish, `attach` puts the archives and their `.sha256` files on the release of the tag. It waits for all systems: if one build fails, nothing is attached until that build passes. If you made the release on GitHub (which also makes the tag), they appear there, and its title and text stay as they are. If there is no release, it makes a **draft**: open Releases, edit the draft, write the text and click **Publish release**.
- **Attestation.** `attest` has GitHub sign a statement that this run built the archives. To check a download: `gh attestation verify <file> --repo oakprow-labs/harbormaster`.
- **If something fails**, the publish stands. Use **Re-run failed jobs**, which does not publish again. Do not use "Re-run all jobs": the publish would fail and nothing would be attached. A file that is already attached is never overwritten; if it differs, the job fails, and you delete the file on the release page first.
- **If a fix needs a new commit**, the tag cannot get it: that release stays without programs.
- **Immutable releases** (a repository setting, off at the time of writing) would refuse files added to a published release. If it is turned on, push the tag yourself, let the workflow make the draft and publish that.

**Try it without a release:** run the `Binaries` workflow by hand, or open a pull request that changes it, its scripts or the dependencies. The archives are kept with the run only.

**Licence texts.** [third_party_licences.py](../scripts/third_party_licences.py) fails if a crate has no licence text or a licence that `deny.toml` does not allow. Some crates ship no text: theirs are stored in [scripts/licences/](../scripts/licences/), taken from their repositories, and listed in `index.json`. For a new one, add the files and an entry there (`declared` is the `license` of its `Cargo.toml`, `dir` the folder, `source` where the text is from). When a stored crate is updated, check that its texts still hold.

## A new crate's first publish
crates.io only takes [trusted publishing](https://crates.io/docs/trusted-publishing) for a crate it already has, so `release.yml` cannot create one. The `First publish` workflow does, once per crate, with a token. It never adds a version to a crate that is already there.

### Set up once
Do this before the first run.

1. In the repository settings, under Environments, make `crates-io-first-publish`:
   - Required reviewers: `gpullela` and nobody else. Leave "Prevent self-review" off.
   - Deployment branches and tags: "Selected branches and tags", with one branch rule, `main`.
   - Turn off "Allow administrators to bypass configured protection rules".
2. Make a crates.io token with the `publish-new` scope only, a short expiry and, if you can, a crate name pattern.
3. Save it as the secret `CARGO_REGISTRY_TOKEN` of that environment. An organisation or repository secret of the same name also works, but the environment does not hold it back: any workflow on any branch can read it without an approval ([GitHub on secrets](https://docs.github.com/en/actions/reference/security/secure-use)).

The workflow refuses to go on if the environment is missing or set up otherwise, because GitHub [creates a missing environment without any protection](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments). It does not check the bypass setting.

### For each new crate
`release.yml` publishes every crate of the workspace that may be published. So a new one is on the release list as soon as it is merged, and a release fails on it until the steps below are done. Do them before the next tag.

1. Get the crate into `main`, with `Cargo.lock` up to date and CI green. Every crate of ours that it depends on, also for development with a version, must already be on crates.io at that version. So publish in dependency order, and not between raising the version for a release and its tag.
2. Run `First publish` by hand on `main` and give the crate's name. It checks everything, does a dry run and then waits for approval. Approve it.
3. If the run fails at or after the upload, look on crates.io before you run it again: the crate may be there.
4. On crates.io, in the crate's settings, add a trusted publisher: owner `oakprow-labs`, repository `harbormaster`, workflow `release.yml`, environment `crates-io`. Then turn on the setting that allows trusted publishing only.
5. In a PR, add the crate to the names at the top of this file.

crates.io lets one user create five new crates at once, then [one every ten minutes](https://github.com/rust-lang/crates.io/blob/main/src/rate_limiter.rs).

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
