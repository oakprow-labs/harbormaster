# 0001. Thin storage layer, no ORM

Status: accepted, 2026-12-20

## Context
harbormaster stores to Turso (embedded) or Postgres. An ORM would hide the differences but adds a large dependency and generated SQL.

## Decision
`crewlog` has a small `Store` trait with one backend per database: `turso` (MIT) for Turso and `sqlx` (MIT OR Apache-2.0) for Postgres. Statements are written once with `?` markers; `numbered_placeholders` rewrites them to `$n` for Postgres. Rejected: an ORM, and writing each statement twice (drifts apart).

## Consequences
Few dependencies and plain SQL. We own the dialect differences. The rewrite skips single- and double-quoted spans only, not dollar-quoted strings or comments; extend the scanner and add a test if a statement needs either.
