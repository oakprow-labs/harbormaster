# 0057. Licence: PolyForm Small Business or PolyForm Noncommercial

Status: accepted, 2026-12-22 (GP; merged in #69). Supersedes ADR 0020.

## Context
harbormaster was under the Apache License 2.0 with Anti-Hypocrite Exclusion (ADR 0020), and all four crates are on crates.io at `0.1.0-alpha.1` under it. GP ordered a move to a choice of two standard licences, unmodified.

## Decision
- The repository and all four crates are offered under `PolyForm-Small-Business-1.0.0 OR PolyForm-Noncommercial-1.0.0`. We call this source available. Neither identifier is OSI-approved ([SPDX licence list](https://spdx.org/licenses/)), so we do not call harbormaster open source.
- `LICENSE-SMALL-BUSINESS.md` and `LICENSE-NONCOMMERCIAL.md` are the project's plain texts, byte for byte ([Small Business](https://polyformproject.org/licenses/small-business/1.0.0.txt), [Noncommercial](https://polyformproject.org/licenses/noncommercial/1.0.0.txt)).
- The `Required Notice:` line is the first line of `NOTICE`. Both texts require recipients to get the plain-text lines that begin that way.
- The manifests use `license`, not `license-file`; crates.io accepts SPDX expressions it knows ([its parser](https://github.com/rust-lang/crates.io/blob/fffb0c58/src/licenses.rs), [Cargo's manifest docs](https://doc.rust-lang.org/cargo/reference/manifest.html#the-license-and-license-file-fields)).
- Without `license-file`, Cargo no longer packages a licence from the root, so each crate folder has relative symlinks to both texts and `NOTICE`. Cargo packages them as regular files.
- `deny.toml` allows Small Business for our four crates only, through [per-crate exceptions](https://embarkstudios.github.io/cargo-deny/checks/licenses/cfg.html). The dependency allow list is unchanged.
- `0.1.0-alpha.1`, and every commit before this change that carried the Apache License 2.0 with Anti-Hypocrite Exclusion, stay under it ([text](https://github.com/oakprow-labs/harbormaster/blob/v0.1.0-alpha.1/LICENSE)). History is not rewritten and the published release is not touched.

## Rejected
- Keeping Apache-2.0 with the exclusion. GP ordered the change.
- One PolyForm licence only. Small Business alone gives no noncommercial permission to a larger organization, and Noncommercial alone none to a small company's commercial work.
- The `Required Notice:` line inside the licence files. They would no longer be the standard texts.
- Copies of the three files in each crate folder instead of symlinks. Four copies can drift apart.

## Consequences
- Use that fits neither licence needs separate terms from the owner.
- A checkout without symlink support holds the link target as text. Do not publish from one.
- `CONTRIBUTING.md` gains no inbound terms: outside pull requests are still closed. The inbound clause that came with the Apache text is gone.

Revisit: if GP wants to offer other terms, or before outside contributions open (they need inbound terms first); change the licence files, `NOTICE`, the workspace `license` field, `deny.toml` and the README in a new ADR. A later change does not reach copies already received, so only later commits and releases can change.

Edit (2026-12-26): The two PolyForm licences were replaced. `harbormaster-client` is now under `Apache-2.0` and the rest of the repository under `AGPL-3.0-only`; the decision file of the pull request that made the change has the details. What was released or committed before that change stays under the licences it carried.
