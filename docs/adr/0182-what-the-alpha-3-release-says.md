# 182. What the 0.2.0-alpha.3 release says about scope, testing and going back

Status: proposed, 2026-12-31.

## Context
0.2.0-alpha.3 adds two optional programs, raises the schema number of a board from 2 to 6, and changed again after its longest test runs.

## Decision
- `SECURITY.md` covers the waker and the run logs too.
- The next release row is 0.3.0.
- One 12-hour run on the final program code, on all three databases, is the last load test before the release. The release commits after it change only the version and docs.
- The release notes give the way back to 0.2.0-alpha.2, with links to that version's own runbook, because its `restore` works differently from the new one.

## Rejected
- Leaving the waker and the run logs out of `SECURITY.md`: they start agents and keep what agents print, so a reader needs to know what they protect (the author's own).
- Another three-day run and big-board run on the final commit: four more days for changes that the 12-hour run also loads (the author's own).
- Linking the way back to the present runbook: a rehearsal showed that its restore section starts with a step that the older server refuses.

## Consequences
- A leak or slowdown that shows only after more than 12 hours could come from the last changes and be missed.
- Revisit: if the 12-hour run shows growth in its calm last hours, repeat the three-day run before the release.
