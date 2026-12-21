# 0045. The reliability suite runs on Postgres too

Status: accepted, 2026-12-21. GP wants Postgres as the shared tier for a per-org server with the reliability suite running on it (cross-session message, 2026-12-21).

## Context
The crash, race, restart and partition checks in `crates/harbormaster/tests/reliability.rs` ran against Turso files only. A shared server on Postgres had the store contract tests but none of the server-level failure checks.

## Decision
The same tests run on either backend. With `HARBORMASTER_TEST_PG_URL` set, each test gets its own schema in that database (made with `psql`; `HARBORMASTER_TEST_PSQL` names the binary) and the server binary starts with `options=-csearch_path=<schema>` in its URL. Without it they use a fresh Turso file as before. The full-disk test stays Turso-only: the disk it fills is the data file's, and a Postgres server's disk is not something the harness limits.

Rejected: one database per test, which needs a role that may create databases and slows every test. Rejected: a Rust Postgres client in the test crate for the schema setup, which adds a dependency for one statement. Rejected: a shared schema with unique id prefixes per test, because `count_notes` checks would see other tests' rows.

## Consequences
The CI Postgres job already sets `HARBORMASTER_TEST_PG_URL`, so the next run there executes these tests on Postgres 18.7 and 19.0 with no workflow change (the runner's `psql` is used). Schemas of finished runs stay in the throwaway database; each test drops its own name first. Revisit: a Postgres-level crash check (kill the Postgres server, not the harbormaster process) needs a harness that owns the database process; that is a separate step.
