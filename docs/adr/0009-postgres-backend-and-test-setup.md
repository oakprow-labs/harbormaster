# 0009. Postgres backend and how it is tested

Status: accepted, 2026-12-20

## Context
`PgStore` must pass the same contract as `TursoStore` (SPEC.md). Tests need a real Postgres. GP chose both a CI service container and a local pgserver (2026-12-20, "Do both").

## Decision
- `PgStore` uses `sqlx` 0.9.1 (MIT OR Apache-2.0; features `runtime-tokio` and `postgres` only, no TLS) with a pool of up to 8 connections and a 5 s acquire timeout. SQL is written with `?` and rewritten by `numbered_placeholders`; `claim_task` is the single conditional `UPDATE`, atomic in Postgres. sqlx 0.9 requires dynamic SQL to be marked safe (`AssertSqlSafe`); the only dynamic text is our own rewritten literals and one schema name checked to be `[A-Za-z0-9_]`.
- `connect("postgres://...")` opens it. A server that cannot be reached is `Error::Backend`, not a panic.
- Tests give each test its own schema (`PgStore::open_in_schema`) so they share no rows, and run from the environment: `HARBORMASTER_TEST_PG_URL` names the server; when it is missing the Postgres tests pass quietly unless `HARBORMASTER_REQUIRE_PG` is set, which makes missing configuration a failure.
- CI (GitHub-hosted runner only) runs the job as a matrix on the service containers `postgres:18.7` and `postgres:19.0` (both tags checked on Docker Hub, 2026-12-20) and sets both variables, so the merge gate runs the Postgres tests on every PR and both versions must pass. 18 is the newest line Amazon Aurora supports, where a central tier would run; 19.0 is the current release, for anyone self-hosting. The tags are exact and are bumped by PR.
- Locally, `scripts/pg-local.sh start|stop` runs pgserver 0.1.4 (Apache-2.0; it bundles PostgreSQL 16.2, which is old, and pgvector, both under the PostgreSQL licence; harbormaster's SQL is plain enough that 16 behaves like 18 and 19, and CI is the gate) as a quick local check only, from a uv environment at `$TMPDIR/harbormaster-pgvenv` (default `/tmp/harbormaster-pgvenv`, override with `PGVENV`), on a unix socket in a throwaway directory with dummy data (no TCP port is opened, so it is local-only by construction). It is started for test runs and stopped afterwards; `stop` deletes the data. Its dependencies are fasteners (Apache-2.0), platformdirs (MIT) and psutil (BSD-3-Clause).
- Rejected: skipping Postgres tests locally and relying on CI round trips (slow); running them only locally (CI is the real gate); an `#[ignore]` marker (a skipped test is a failing test with the alarm off).

## Consequences
Dependency tree grows to 414 packages; the licence audit found the same exceptions as ADR 0004 (`htmlescape` and `r-efi` taken under MIT; `cfg_block` is Apache-2.0 by its LICENSE file). Revisit: add TLS (a sqlx feature plus a CA setup) before Postgres is reached over a network.
