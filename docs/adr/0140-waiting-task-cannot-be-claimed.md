# 140. A task that waits cannot be claimed or taken over

Status: proposed, 2026-12-26.

## Context

This is step 3 of [ADR 0067](0067-a-task-can-wait-for-other-tasks.md), which has the rule, the order of reasons, what it costs and what was rejected for it. Until this change `waiting` is only shown.

## Decision

- The rule of ADR 0067 is taken as written there: the refusal `waiting`, for claims and takeovers, after `not_for_you` and before `repo_full`.
- A waiting task in a paused repo is therefore `waiting`, no longer `repo_full`. The test that expected `repo_full` keeps its name and inputs, and that one answer is changed.

## Rejected

The author's own alternatives, beside those in ADR 0067:

- `repo_full` for a waiting task only when its repo is paused: the order of reasons would depend on the value of the limit.
- Putting the new test in the place of the old one: the old one states one case plainly, and keeping both costs little.
- Releasing steps 1 and 2 without this one: a task would be shown as `waiting` and could still be claimed.

## Consequences

- A program that knows `repo_full` and not `waiting` shows the text of the refusal for such a task.
- Someone who paused a repo learns of the pause for such a task only once its blockers are done.

Revisit: people who pause a repo are misled by `waiting`. The order is in the `lost` function of each store and in ADR 0067; changing it after a release changes what programs see.
