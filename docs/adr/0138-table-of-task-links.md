# 138. Add the table of task links and the state `waiting` before any way to make a link

Status: proposed, 2026-12-26.

## Context

Task links ([ADR 0067](0067-a-task-can-wait-for-other-tasks.md)) are too large for one review. They add a schema number, a column of meaning in the backup file and new public names, which are costly to change after a release.

## Decision

- The first part has what is stored and what is read: the table, the state `waiting`, `Task::blocked_by`, `Snapshot::links`, restore and the backup file. Making and removing links, the rule for claims and the requests come after it, as ADR 0067 lists them. They are released together.
- The tests of the step to the table of repo limits stay, and run the upgrade with the steps up to that one. The one test that sees only the public API cannot do that, so it now expects the newest tables.

## Rejected

The author's own alternatives:

- One change for the table and for making links: too large to review.
- The table without the state `waiting`: a restored board would have links that no reader could see.
- A public way to upgrade to an older number, so that the public test could stop at number 3: a name to keep stable for one test.

## Consequences

- Until the next parts, only `restore` puts links in a database, and a claim of a waiting task wins.
- `get_task` and `list_tasks` need the new table, so they fail on a database that was not upgraded.

Revisit: a release before the rule for claims is in. It would then have to be said in the release notes that `waiting` is only shown; nothing in the code would change.
