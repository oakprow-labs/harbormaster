# 134. A release carries programs for Linux x86-64

Status: proposed, 2026-12-26. Adds to ADRs 0029, 0036 and 0126.

## Context

Using harbormaster needed Rust and a build. The owner asked for ready-made programs on the GitHub release: Linux x86-64 only for now, with Arm Linux and Windows by 0.3.0 and Mac once the programs can be signed. The `ubuntu-22.04` runners are [being retired](https://github.com/actions/runner-images/issues/14254), and the newer ones have a C library that many distributions do not.

## Decision

- `binaries.yml` builds `harbormaster` and `harbormaster-mcp` with `--release --locked` in an AlmaLinux 9 container pinned by digest, so they need glibc 2.34 or newer. It smoke-tests the unpacked archive.
- One `.tar.gz` with both programs, LICENSE, NOTICE, a README with a link to the source of the tag, the licence texts of the linked crates and the copyright file of the Rust standard library. A `.sha256` file and GitHub's build attestation go with it.
- `scripts/third_party_licences.py` makes the licence texts from `cargo metadata` and fails on a missing text or a licence that `deny.toml` does not allow. For a crate that ships no text it uses one stored in `scripts/licences/`, taken from the crate's repository. Where the repository has none either, a standard text with a note is stored.
- `binaries` needs only `verify`; `publish` does not need it. `attest` and `attach` need `publish` and `binaries`. Only `attach` may write to the repository.
- `attach` uses the release that is there and leaves its text alone, makes a draft if there is none, and never overwrites a file.

## Rejected

- Mac programs without a signature: macOS blocks or warns about them, and the owner wants them signed first.
- cargo-dist: a new tool that writes and owns the release workflow.
- cargo-binstall: it installs from such archives, but the user needs another tool first.
- Building on `ubuntu-24.04` directly: the programs could need glibc up to 2.39. The author's own.
- Building on `ubuntu-22.04`: it is being retired.
- A static musl build: another C library and memory allocator than the tests run with, and a C toolchain to add. The author's own.
- Failing for every crate without its own text, with no stored copies: no build could pass. The author's own.
- Building inside the `publish` job: a failed build could stop a publish. The author's own.

## Consequences

- The container image must be moved on by hand, and its `gcc` and `python3.11` are not pinned.
- A new dependency without a licence text fails `Binaries`, which runs on pull requests that change the dependencies but is not required to merge.
- A release whose tagged commit cannot be built stays without programs.
- The list of licences may name a few crates more than are linked, because `cargo metadata` settles features for the whole workspace. None that is linked is missing.
- Turso's code ported from PostgreSQL is under the PostgreSQL License, which the licence check does not see; its text is shipped.
- Revisit: for Arm Linux and Windows by 0.3.0, add a job or a matrix row in `binaries.yml` with its own artifact name `binaries-*`, pass the target and platform name to the scripts, and adjust the README in the archive; `attest` and `attach` take every `binaries-*` artifact. For Mac once signing is possible, the same plus a signing step with its own secret and approval.

## Sources

- [runner images](https://github.com/actions/runner-images#available-images) and the [retirement of ubuntu-22.04](https://github.com/actions/runner-images/issues/14254).
- GitHub on [artifact attestations](https://docs.github.com/en/actions/security-guides/using-artifact-attestations-to-establish-provenance-for-builds) and [reusable workflows](https://docs.github.com/en/actions/how-tos/reuse-automations/reuse-workflows).

Edit (2026-12-31): programs for Linux on Arm and for Windows are proposed in [ADR 0198](0198-programs-for-windows-and-linux-on-arm.md), each as a job of its own in `binaries.yml`. `attest` did need a change, because the Windows archive is a `.zip`.
