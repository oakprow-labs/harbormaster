# 116. Block outside pull requests with the repository setting

Status: accepted, 2026-12-26.

## Context

Outside contributions are not open yet. `.github/workflows/close-outside-prs.yml` should have closed pull requests from outside the organisation. It never ran: [every run](https://github.com/oakprow-labs/harbormaster/actions/workflows/close-outside-prs.yml) failed to start, because [GitHub blocks its trigger, `pull_request_target`, on public repositories by default](https://docs.github.com/en/actions/reference/security/securely-using-pull_request_target).

## Decision

The workflow is deleted. The repository's setting for who can open pull requests is "Collaborators only", read back through the API on 2026-12-26 (`pull_request_creation_policy` is `collaborators_only`).

## Rejected

Both alternatives are the author's own.

- Allowing `pull_request_target` for this repository so that the workflow runs: that trigger gives a workflow a token with write access on pull requests from strangers, and the setting refuses them earlier.
- Keeping the file as a second barrier: it does nothing and adds a failed run to every pull request.

## Consequences

- The trigger takes the workflow from the default branch, so failed runs go on until the deletion is on `main`.
- The setting is not in the repository. Only an administrator can change it.

Revisit: when outside contributions open; change the setting and `CONTRIBUTING.md` together.
