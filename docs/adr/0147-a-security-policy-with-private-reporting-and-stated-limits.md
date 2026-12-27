# 147. A security policy with private reporting and stated limits

Status: accepted, 2026-12-27.

## Context

harbormaster is public and its crates are on crates.io as alphas, but the repository had no `SECURITY.md` and did not say where to report bugs. The server has no authentication. Several sizes are not bounded: the client's reply limit is off by default, and `harbormaster-mcp` and the backup reader read lines of any length.

## Decision

- Vulnerabilities are reported through GitHub private vulnerability reporting, which is enabled in this repository.
- Supported versions are the newest pre-release on crates.io and the latest commit on `main`, named without a version number.
- The policy lists what is in scope and, separately, the known limits that are not reports.
- The unbounded sizes are a known limit: running out of memory only because such input is very large is not a report. A crash, a hang or memory use far beyond what the input's size explains stays in scope.
- No response or fix time is promised.
- `CONTRIBUTING.md` says where bugs and feature requests go, which checks `ci.yml` runs on a pull request, and which other workflows run on some pull requests.

## Rejected

- An email address for reports: it needs a mailbox that somebody watches, and GitHub's private form keeps the report beside the code (the author's own).
- Response or fix deadlines: a small project cannot keep them reliably (the author's own; rcad-kernel's policy makes no such promise either).
- Supporting older pre-releases with backported fixes: the alphas may change the API and wire format without notice (the author's own).
- Leaving the known limits out: reporters would send what the docs already state (the author's own).
- Keeping all unbounded memory use in scope: it would invite reports of behaviour that is there by design (the author's own).
- Adding size limits in this change: it is a change to code and behaviour, and this change is docs only (the author's own). ADR 0064 already rejected a default reply limit in the client.

## Consequences

- A change that adds authentication, TLS, a connection limit or a size limit has to update the known limits and the scope in `SECURITY.md`.
- The check commands and workflow triggers in `CONTRIBUTING.md` are a copy of `.github/workflows/` and have to follow it.
- Revisit: if a very large reply, line or backup file should count as a vulnerability, cap the reads in `crates/mcp/src/lib.rs`, `crates/harbormaster/src/backup.rs`, `crates/harbormaster/src/repos.rs` and the callers of the client, and drop the known limit in `SECURITY.md`.
- Revisit: when a release is meant for production use, decide which older versions get fixes; the change is in the "Supported versions" section.

## Sources

- [GitHub: privately reporting a security vulnerability](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/report-privately)
- [GitHub: adding a security policy](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/configure-vulnerability-reporting/add-security-policy)
- [OpenSSF Best Practices criteria, passing level](https://www.bestpractices.dev/en/criteria/0)
- [rcad-kernel's SECURITY.md](https://github.com/oakprow-labs/rcad-kernel/blob/main/SECURITY.md)
- [ADR 0016](0016-authentication-proposal.md), [ADR 0042](0042-mesh-bind-and-allowlist.md), [ADR 0053](0053-close-after-a-line-that-is-not-json.md), [ADR 0064](0064-client-reply-limit.md)
