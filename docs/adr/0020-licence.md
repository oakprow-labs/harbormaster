# 0020. Licence: Apache License 2.0 with Anti-Hypocrite Exclusion

Status: accepted by GP's decision of 2026-12-21; this PR waits for his approval.

## Context
harbormaster had no licence (ADR 0010: "no licence, nothing") and the pick was open. GP chose, for all Oakprow repositories, Apache License 2.0 with an exclusion: Apache-2.0 for everyone except Anthropic and any AI provider whose terms stop customers from building competing models, agents or applications. Anyone may still use any AI tool, including an excluded provider's, to work on the code.

## Decision
`LICENSE` holds the title, the exclusion text GP gave, then the unmodified Apache 2.0 text from apache.org. Cargo metadata uses `license-file = "LICENSE"` in the workspace and both crates (a non-SPDX licence cannot be a `license` expression). `NOTICE` names the same holder as the sibling repos, Gourav Pullela, for GP to confirm. Rejected: plain Apache-2.0, MIT or BSD, since GP wants the exclusion. Nothing is published.

Revisit: if a lawyer or crates.io objects to the wording (clause 1(b) is broad and has had no legal review), or GP wants an OSI licence, change `LICENSE` and the metadata; the change is one file and three manifest lines. Note for any release: the licence is not an OSI open-source licence, so wording like "open source" should not be used.
