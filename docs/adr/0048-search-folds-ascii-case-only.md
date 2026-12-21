# 0048. Note search folds ASCII case only

Status: accepted, 2026-12-21 (supersedes "Both ignore case" in ADR 0011).

## Context

ADR 0011 compares `lower(body)` with `lower(pattern)` on both backends. Turso's `lower()` folds ASCII only: a search for `ärger` did not find `ÄRGER`. Postgres `lower()` follows the database locale, so with a Unicode locale it folds more.

## Decision

Both backends ignore ASCII case only. Postgres applies `COLLATE "C"` to the body and the pattern, so the result no longer depends on the database locale.

## Rejected

- A column with the body folded in Rust: full Unicode folding on both backends, but it needs a migration, a backfill and changes to both note inserts.
- Filtering in Rust: reads every note on each search and needs our own `LIKE` matcher.

## Consequences

On Postgres, searches no longer ignore the case of non-ASCII letters.
