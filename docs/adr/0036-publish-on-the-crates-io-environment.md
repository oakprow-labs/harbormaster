# 0036. Publish through the crates-io environment; run CI in the merge queue

Status: accepted, 2026-12-21

## Context
ADR 0029 left the environment out because required reviewers on a private repository depend on the plan. The repository is public now, and GP set up a `crates-io` environment: him as required reviewer, deployments limited to tags `v*`. He also wants a merge queue, which needs CI to run on `merge_group`.

## Decision
- The publish job runs on `environment: crates-io`, so a tag push publishes only after GP approves in GitHub. The `verify` checks stay (tag equals version, commit on main, CI green on it).
- The manual dry run is its own job without the environment. The environment accepts only tag refs, so a dry run on `main` placed on it would be blocked. A manual run still can never upload, and the publish job's `if` is a tag push only.
- `ci.yml` also triggers on `merge_group`. Its change detection treats any non-pull-request event as a code change, so the queue runs everything, and the `gate` check name is unchanged.

## Rejected
- One job with the environment for both: blocks dry runs on `main`.
- Dropping the tag protection ruleset and relying on the environment alone: two gates cost nothing.

Edit (2026-12-26): PR #PRNUM. The dry-run job, still without the environment, now runs on tags too, and the publish job needs it. So the approval is only asked for after a dry run has passed.
