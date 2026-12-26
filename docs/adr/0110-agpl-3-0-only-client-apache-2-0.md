# 110. Licences: AGPL-3.0-only, and Apache-2.0 for the client

Status: accepted, 2026-12-26.

## Context
The repository and its crates were offered under `PolyForm-Small-Business-1.0.0 OR PolyForm-Noncommercial-1.0.0` ([ADR 0057](0057-polyform-licences.md)), neither of which is OSI-approved. The owner picked new licences. `harbormaster-client` is the library that other programs link to talk to the server; its normal dependencies include none of the other crates.

## Decision
- `harbormaster-client` is `Apache-2.0`. Everything else in the repository is `AGPL-3.0-only`, including `harbormaster-mcp`, `harbormaster-dashboard`, the skill and the docs. We call harbormaster open source.
- `LICENSE` is the AGPL text and `crates/client/LICENSE` the Apache text, both unmodified. The other crate folders hold symlinks to `LICENSE`.
- The client has its own `NOTICE`, so that what its redistributors must pass on is about the client only.
- The skill file states its licence in its frontmatter, because users copy it on its own.
- `deny.toml` allows `AGPL-3.0-only` for `crewlog`, `harbormaster` and `harbormaster-mcp` alone. The dependency allow list is unchanged.
- Versions and commits from before the change stay under the licences they carried.

## Rejected
- Keeping the PolyForm pair. The owner picked otherwise.
- Apache-2.0 for `harbormaster-mcp` and the dashboard, which depend only on the client. It would let closed programs be built from their code, and the owner picked AGPL-3.0-only for everything but the client.
- `AGPL-3.0-or-later`. The owner picked version 3 only.
- A second licence file at the root for the client. The text belongs in the folder it covers (the author's own).

## Consequences
- Whoever conveys a program that includes AGPL code must offer the source of the whole program under the AGPL (sections 5 and 6). Whoever modifies the AGPL code and lets users interact with that version over a network must offer them its source (section 13).
- The client can be used in closed products. Its patent licence ends for whoever starts patent litigation over the work (Apache section 3).
- The client's tests use `crewlog` and `harbormaster` as development dependencies, which are not passed on to programs that depend on the client.
- The server, the MCP server and the dashboard have no built-in link to their source. Whoever modifies one and offers it over a network has to add the offer.
- Relative links to the removed PolyForm files, in the changelog and the `0.2.0-alpha.1` notes, break until they point at the `v0.2.0-alpha.1` tag.
- There are still no inbound terms; outside pull requests stay closed.

Revisit: the licence files, both `NOTICE` files, the `license` fields in `Cargo.toml` and `crates/client/Cargo.toml`, `deny.toml`, `skills/harbormaster/SKILL.md`, `crates/mcp/tests/skill.rs`, the README, the roadmap and `docs/WINDOWS.md`.

## Sources
- [AGPL-3.0](https://www.gnu.org/licenses/agpl-3.0.html), [Apache-2.0](https://www.apache.org/licenses/LICENSE-2.0)
- [SPDX licence list](https://spdx.org/licenses/)
- [GNU license list](https://www.gnu.org/licenses/license-list.html)
- [Cargo: the license field](https://doc.rust-lang.org/cargo/reference/manifest.html#the-license-and-license-file-fields), [development dependencies](https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html#development-dependencies)
