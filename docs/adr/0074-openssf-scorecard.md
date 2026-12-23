# 0074. The OpenSSF Scorecard runs weekly on main, unpublished

Status: proposed, 2026-12-23; the workflow needs the owner's approval.

## Context
No workflow here checks how the repository itself is set up: branch rules, workflow permissions, pinned actions, known vulnerabilities in dependencies. [OpenSSF Scorecard](https://github.com/ossf/scorecard/blob/v5.7.0/docs/checks.md) checks these and scores each one.

## Decision
- A separate workflow, `scorecard.yml`, runs [`ossf/scorecard-action` v2.6.0](https://github.com/ossf/scorecard-action/releases/tag/v2.6.0) (Scorecard v5.7.0, [Apache-2.0](https://github.com/ossf/scorecard-action/blob/23f22cd43608bae7a1f1fa2603d7314dee9538a5/LICENSE)) every Tuesday at 03:41 UTC, and by hand. The gate does not wait for it.
- `publish_results` is off, so nothing is signed or sent to the Scorecard service, and there is no badge.
- It uses only the default `GITHUB_TOKEN`, which upstream [recommends](https://github.com/ossf/scorecard-action/blob/23f22cd43608bae7a1f1fa2603d7314dee9538a5/README.md#authentication-with-fine-grained-pat-optional). The job's one permission is `security-events: write`, for the upload to code scanning.
- The action runs twice, because one run writes one format. JSON has every check that ran and the total score, and is kept as a workflow artifact. SARIF goes to code scanning, and [leaves out](https://github.com/ossf/scorecard/blob/v5.7.0/pkg/scorecard/sarif.go) every check that passes or could not be decided and, by the action's [default policy](https://github.com/ossf/scorecard-action/blob/23f22cd43608bae7a1f1fa2603d7314dee9538a5/policies/template.yml), Contributors and Signed-Releases.
- The upload to code scanning needs no setting: it is [available for public repositories](https://docs.github.com/en/code-security/how-tos/find-and-fix-code-vulnerabilities/integrate-with-existing-tools/upload-sarif-file), and only private and internal ones must enable it. It is the last step, so if it is refused the artifact is already saved.
- `github/codeql-action/upload-sarif` and `actions/upload-artifact` are MIT. The CodeQL program has its own terms, but the upload [runs it only for more than one file](https://github.com/github/codeql-action/blob/536ab0cf61cdc964bbc218ac93b5274e7c297b2c/src/upload-lib.ts#L623), and we send one.
- [`cache-mode: none`](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#cache-mode) keeps the workflow away from the caches that CI restores.

## Rejected
- Publishing the results, which the badge needs. It [writes an entry to a public transparency log](https://github.com/ossf/scorecard-action/blob/23f22cd43608bae7a1f1fa2603d7314dee9538a5/signing/signing.go) and needs `id-token: write`.
- A personal access token. It would [add only](https://github.com/ossf/scorecard-action/blob/23f22cd43608bae7a1f1fa2603d7314dee9538a5/docs/authentication/fine-grained-auth-token.md) the administrator settings of classic branch protection, which this repository does not use (it has rulesets), and the experimental Webhooks check, which is off.
- Running on every push to `main`. The action does not need it, and the settings it checks change rarely.
- The `branch_protection_rule` event of the [upstream example](https://github.com/ossf/scorecard-action/blob/df56f2da613afd0cc697279be0dc6885df9bce34/examples/scorecard.yml). GitHub documents it for branch protection rules, not rulesets.
- An artifact alone, without code scanning. It would need no write permission, but two runs would have to be compared by hand; code scanning keeps a list of open and fixed findings.

## Consequences
- The workflow cannot be tried from a pull request. A schedule runs [only from the default branch](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#schedule), and the action [refuses a manual run from any other](https://github.com/ossf/scorecard-action/blob/23f22cd43608bae7a1f1fa2603d7314dee9538a5/options/options.go). The first run comes after this reaches `main`.
- Not published does not mean private. The action [prints its results to the job log](https://github.com/ossf/scorecard-action/blob/23f22cd43608bae7a1f1fa2603d7314dee9538a5/internal/scorecard/format.go), and anyone signed in to GitHub can read the log and the artifact of a public repository.
- The pinned commit fixes the action's own file, but [that file](https://github.com/ossf/scorecard-action/blob/23f22cd43608bae7a1f1fa2603d7314dee9538a5/action.yaml) names its container image by tag. Whoever can move the tag can change what runs. The only write permission its token has is code scanning.
- The checks look things up at other public services, such as [OSV](https://github.com/ossf/scorecard/blob/v5.7.0/clients/osv.go) for known vulnerabilities.
- The SBOM and Webhooks checks are [experimental and off](https://github.com/ossf/scorecard/blob/v5.7.0/internal/checkdef/definitions.go). They could be turned on for the JSON run only: the default policy does not list them, and the SARIF run stops with an error on a check it does not list.
- Not checked: whether the default token can see who may bypass the rulesets. Scorecard [reads an empty list as no bypass](https://github.com/ossf/scorecard/blob/v5.7.0/clients/githubrepo/branches.go#L552), so if the list is hidden, Branch-Protection may score too well.
- Upstream calls [manual runs experimental](https://github.com/ossf/scorecard-action/blob/23f22cd43608bae7a1f1fa2603d7314dee9538a5/README.md).
- GitHub stops the schedule after 60 days without activity in the repository.
- Revisit: if the results should be public, publishing is one input and one permission; the entries in the public log stay.
