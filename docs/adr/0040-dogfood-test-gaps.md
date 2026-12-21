# 0040. Test gaps found by the dogfood run

Status: accepted, 2026-12-21

## Context
Four Sonnet agents and four Haiku reviewers worked on a scratch copy of this repository through the harbormaster MCP server (2026-12-21). Two agents wrote tests for gaps from the 0.1.0 review. Both agents wrote tests; neither changed behaviour.

## Decision
- The crewlog contract tests (Turso, MVCC, Postgres) pin what a negative `ttl` does at the store layer: `renew_lease` and `reclaim_expired` accept it and produce a lease that is already over (`lease_until` is `now + ttl`). The server refuses a negative ttl before it reaches the store, so over the wire it is an error.
- An MCP test pins the default lease of `task_claim` at 900 seconds (ADR 0022).

## Rejected
- Making the store refuse a negative ttl: a change of the public `Store` contract, left for GP; the tests make a later change visible.

Not included: tests for invalid UTF-8 request lines and unknown request fields (two more agent commits that both append to `crates/harbormaster/tests/server.rs`); they follow in a second PR.
