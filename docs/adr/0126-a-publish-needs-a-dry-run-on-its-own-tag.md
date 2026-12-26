# 126. A publish needs a dry run on its own tag

Status: accepted, 2026-12-26. Adds to ADRs 0029 and 0036.

## Context

`release.yml` did its dry run only when it was started by hand. On a tag the job was skipped and the publish went straight to the owner's approval. That a dry run had passed on the commit was a step in `docs/RELEASING.md`, which nothing enforced. The owner asked for the dry run to be forced before a publish.

## Decision

- The `dry-run` job runs on a tag as well as by hand, and `publish` needs it. GitHub asks for the approval of the `crates-io` environment only when the jobs that `publish` needs have passed.
- The dry-run job stays without the environment, the publishing token and the `id-token` permission.
- The dry run by hand before the tag stays in the release steps.

## Rejected

- Checking that an earlier run by hand passed on the commit. It proves the same, but the owner would have to look in another run. The author's own.
- Doing the dry run as a step of the publish job. The approval comes before the first step of that job. The author's own.

## Consequences

- A tag takes a few minutes longer to reach the approval.
- A dry run does not log in or upload, so those steps can still fail in the publish itself.
- Recovery from a publish that stopped half way is as hard as before: a second run passes the dry run, and then cargo refuses because a crate already has that version.
- Revisit: if `Semver` should be forced as well; it would become a job of this workflow that `publish` needs.

## Sources

- GitHub on [jobs that need other jobs](https://docs.github.com/en/actions/how-tos/write-workflows/choose-what-workflows-do/use-jobs) and on [environments with required reviewers](https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments).
- Cargo on [`cargo publish --dry-run`](https://doc.rust-lang.org/cargo/commands/cargo-publish.html).
