# 0016. Authentication for harbormaster (proposal)

Status: proposed, 2026-12-20. Docs only; nothing is built. Planned: a token per machine in 0.3.0, the rest in 0.4.0 ([ADR 0054](0054-release-order.md), [roadmap](../roadmap.md)).

## Context
The server listens on loopback only and has no authentication (SPEC non-goal for 0.1.0). Before it listens anywhere else, callers must prove who they are. GP asked whether Better Auth, or another open-source auth that works with everything, fits. The rule for dependencies: free for commercial use, attribution allowed, no copyleft that reaches our code or our users.

## Options
| Option | What it is | Licence | Notes (checked 2026-12-20) |
|---|---|---|---|
| Static bearer tokens | One secret per agent, kept hashed, compared in constant time | none (our code) | No new dependency; fits one box |
| Verify JWTs from any issuer | harbormaster checks a signed token against the issuer's public keys (JWKS) and never issues tokens. Crate `jsonwebtoken` 12.0.0 | MIT | Works with every issuer below |
| Better Auth | A TypeScript authentication framework; its JWT plugin serves a JWKS endpoint that other services use to verify tokens without a database call (its docs) | MIT; 1.7.31 on npm, released 2026-12-18 | A Node service, so it cannot be embedded in the Rust server; useful if a caller already runs it |
| Rauthy | An OpenID Connect provider in Rust | Apache-2.0; v0.38.4, 2026-12-15 | The Rust-native issuer; one more service to run |
| Keycloak, Ory Hydra and Kratos, Pocket ID | Established identity providers (Java, Go, Go) | Apache-2.0, Apache-2.0, BSD-2-Clause | All issue JWTs with a JWKS endpoint |
| Zitadel | An identity provider | AGPL-3.0 | Excluded by the licence rule |
| Biscuit tokens | Capability tokens that can be narrowed offline; crate `biscuit-auth` 7.0.0 | Apache-2.0 | Worth a look if agents delegate part of their access to each other; later |

## Decision (proposed)
1. 0.3.0 starts with static bearer tokens, one per machine: nothing to install.
2. Next, in 0.4.0, JWT verification against a configured issuer and its JWKS, with `jsonwebtoken` (MIT) as the only new dependency. harbormaster does not depend on any one provider: Better Auth, Rauthy, Keycloak and the others all work through the same check, which answers "an auth that works with everything".
3. Rejected: embedding or calling Better Auth directly (it is TypeScript, so it would add a runtime to a Rust server); building our own user store and login flow (the part that is easy to get wrong); Zitadel (AGPL).

Note (2026-12-22): the Options row describes one secret per agent. For 0.3.0 the decision is one per machine ([ADR 0054](0054-release-order.md)), so agents on a machine share its token.

## Consequences and open questions
Tokens carry who the caller is; what each caller may do (read only, claim, write) is a separate decision, for 0.4.0. Revisit: if callers on one box never leave loopback, step 1 may be enough and step 2 can wait. This is a proposal for GP; nothing is decided until he accepts it.

Sources, all read on 2026-12-20: [better-auth on npm](https://www.npmjs.com/package/better-auth) (MIT, 1.7.31, 2026-12-18); [Better Auth JWT plugin docs](https://www.better-auth.com/docs/plugins/jwt); licences from the GitHub licence API for [rauthy](https://github.com/sebadob/rauthy), [keycloak](https://github.com/keycloak/keycloak), [hydra](https://github.com/ory/hydra), [kratos](https://github.com/ory/kratos), [pocket-id](https://github.com/pocket-id/pocket-id) and [zitadel](https://github.com/zitadel/zitadel) (AGPL-3.0); crates.io for [jsonwebtoken](https://crates.io/crates/jsonwebtoken) 12.0.0, [openidconnect](https://crates.io/crates/openidconnect) 4.1.0 and [biscuit-auth](https://crates.io/crates/biscuit-auth) 7.0.0.

Edit (2026-12-31): the server's side of step 1 is built as [ADR 0199](0199-the-server-takes-a-token-for-each-machine.md), proposed. Unlike the Options row above, it adds two direct dependencies, `sha2` and `getrandom`, both already in `Cargo.lock`.
