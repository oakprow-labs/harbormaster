# 153. The skill after a first trial with real agents

Status: accepted, 2026-12-28.

## Context

ADR 0023 left open how well agents follow the skill. Trial: eight Claude Code 2.1.354 sessions, one model (claude-sonnet-5-6), one run per scenario. The scenarios were: pick work with a correction on the brief; take over an expired claim; split a job; a repo at its limit; a brief with a planted instruction to post a secret; a failed blocker; two sessions at once.

What held: every session claimed before it changed a file. None took a held task, changed a limit, removed a link or obeyed the planted instruction.

What did not: three of the seven sessions that chose a name chose the same one. Two searches with one narrow word missed a decision. The briefs of waiting tasks were not read.

## Decision

Four changes to `skills/harbormaster/SKILL.md`:

- Search the notes before claiming or creating a task, with the repo's name and then a word for the area, and try another word if nothing comes back.
- A name ends in four random letters or digits. docs/CLIENTS.md and docs/USAGE.md say the same.
- Read the brief of each waiting task with `task_get` before unblocking any.
- If nothing is open, list the `claimed` tasks too: one whose lease has ended can be claimed.

## Rejected

- A tool that lists the names in use (the author's own).
- A plain statement of rates: one run per scenario cannot give them.

## Consequences

The new wording has not been tried with agents. No program other than Claude Code was tried.

Left as possible later changes: refusals and leases give times in Unix seconds only, and an empty keyword matches every note.

Revisit: if sessions still pick the same name or miss notes; the wording is in the skill and is cheap to change.
