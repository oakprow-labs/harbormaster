# 0031. Temp-directory defaults in the Postgres helper; one file per ADR number

Status: accepted, 2026-12-21

## Decision
- `scripts/pg-local.sh` defaults its virtualenv and data directory to `${TMPDIR:-/tmp}/harbormaster-*` instead of a path on the author's machine. `PGVENV` and `PGDATA_DIR` still override. ADR 0009 names the new default.
- Two files carried number 0014. The second held only an `Edit (2026-12-20)` paragraph for 0014, so it is appended to `0014-progress-states-as-in-rcad.md` unchanged and the stray file is removed. No text was lost.

## Rejected
- Deleting the second file outright: it held the only record of the release-column decision.
- Renumbering it: other ADRs and commits refer to 0014.
