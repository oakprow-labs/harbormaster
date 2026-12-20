## crewlog placeholders, 2026-12-20

Statements are written with `?` markers; `numbered_placeholders` rewrites them to `$n` for Postgres. Rejected: writing every statement twice, once per dialect (drifts apart).
Limit: it skips single- and double-quoted spans only; dollar-quoted strings and comments are not understood. Revisit: if a statement needs either; extend the scanner and add a test.

Backend crates checked on crates.io on 2026-12-20: `turso` is MIT (0.8.4 stable, 0.9.0-pre.10 newest; 0.9 is pre-release, so the first backend PR starts from 0.8.4); `sqlx` 0.9.1 is MIT OR Apache-2.0. Both meet the licence minimum; transitive licences are checked when each is added.
