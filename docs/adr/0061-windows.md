# 0061. Windows is checked in CI

Status: proposed, 2026-12-22; the workflow needs the owner's approval.

## Context
Nothing built or tested this workspace on Windows.

## Decision
- A separate workflow, `windows.yml`, builds, lints and tests on `windows-latest` with Turso, on pushes to `main` and on pull requests that change more than documentation.
- The gate does not wait for it, so a failure there does not block a merge.
- It is a separate file because `release.yml` publishes only if the whole `ci.yml` run succeeded.
- Postgres is not tested on Windows.
- The reliability suite starts the server directly, not through `sh`, so that its kill reaches the server on every system. The full-disk test needs `ulimit` and stays Unix-only.
- `.gitattributes` checks every text file out with LF line endings. With `core.autocrlf=true`, the usual Windows setting, `skill.rs` failed on CRLF.

## Rejected
- Making the check required at once: nobody knows yet how often it fails.
- A job inside `ci.yml`: an optional job there could still stop a release.
- Building without testing: the risks are file locks, killed processes and shutdown, which only tests show.

Revisit: once the job has been green for a while, require it in the gate; that is a change to the workflows.
