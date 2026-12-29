# 0011. Note search: literal keywords, explicit patterns

Status: accepted, 2026-12-20 (supersedes the raw `LIKE` choice in ADR 0006)

## Context
The spike used `LIKE '%word%'`, so `%` and `_` in a keyword acted as wildcards. Agents paste arbitrary text into searches, so `50%` would match `50 items` without anyone noticing. GP chose literal matching by default and a separate, explicit pattern search.

## Decision
- `search_notes(keyword)` matches the keyword as plain text anywhere in the body. `%`, `_` and `\` in it are ordinary characters (escaped with `ESCAPE '\'`).
- `search_notes_pattern(pattern)` takes a SQL `LIKE` pattern for the whole body: `%` any run, `_` one character, `\` escapes either. It is a separate method and a separate server operation (`search_notes_pattern`), never the default.
- Both ignore case, on both backends, by comparing `lower(body)` with `lower(pattern)`. Rejected: plain `LIKE`, which is case-insensitive on Turso and case-sensitive on Postgres; `instr`/`strpos`, which need different SQL per backend.
- Results are ordered by `ts` then `id`.

## Consequences
The same contract tests pass on Turso and Postgres. `lower()` folds ASCII on Turso and Unicode on Postgres, so non-ASCII case folding can differ; revisit if that matters. Regular-expression or full-text search would be further explicit methods, each with its own ADR.

Edit (2026-12-29): on Turso `search_notes` now looks for the keyword with `instr(lower(body), lower(keyword)) > 0`, which replaces the rejection of `instr` above for that backend. Turso refuses a `LIKE` pattern over 50,000 bytes, so a longer keyword gave an error, and a long keyword that nearly matches a long note took seconds. `instr` has no such limit, takes time in proportion to the note, and folds ASCII case as before. Rejected: our own `LIKE` in Rust for long patterns, which is slower still. `search_notes_pattern` stays with `LIKE`, so a pattern over 50,000 bytes is still refused on Turso. Postgres stays with `LIKE` for both: it has no such limit, but the same slow case. Revisit: if that matters, `strpos` in the Postgres store's `search_notes`.
