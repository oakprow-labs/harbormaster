# 0050. Search case folding differs by backend

Status: accepted, 2026-12-21 (supersedes ADR 0048; amends "Both ignore case" in ADR 0011).

## Context

Turso's `lower()` folds ASCII letters only. Postgres `lower()` follows the database's locale. ADR 0048 narrowed Postgres to ASCII so the two agreed, which lost matches such as `ärger` for `ÄRGER`.

## Decision

Postgres folds by the database's locale again. Turso stays as it is, with no migration. The shared contract promises ASCII folding; each backend has a test for what it does beyond that.

## Rejected

- Keeping ADR 0048: Postgres users lose non-ASCII matches.
- A column with the body folded in Rust: the same folding on both, but it needs a migration and a backfill. Not for now.

## Consequences

The same search can return more notes on Postgres than on Turso. A Postgres database created with the `C` locale folds ASCII only.
