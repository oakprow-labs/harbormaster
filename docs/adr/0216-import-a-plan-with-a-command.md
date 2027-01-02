# 216. Import a plan with a command

Status: proposed, 2027-01-02. Builds on [ADR 0215](0215-the-import-reports-and-never-removes-a-link.md).

## Context

ADR 0215 says what the import does. This change adds the command.

## Decision

- The command and the report of a new task that waits for a cancelled one come together.
- The report covers every cancelled task that the new task is linked to, in one line. It does so for each item that does not count as finished: an unticked one, and also a ticked one that the reader did not accept.
- The reports of a link that differs quote the id of a blocker if it is not one plain word, such as one with a space, a line break or a control character. Any session can make a task with such an id. An ordinary id prints as it is.
- The commands that talk to a running server share one connection type. Its messages hide an address that may hold a password.

## Rejected

- Reporting only unticked items' cancelled tasks: a task linked for a ticked item that cannot be read would wait just as long. This option is the author's own.
- Quoting the whole list of blockers as one string: the ids could not be told apart. This option is the author's own.

## Consequences

- Most tests of the import's other cases come in a following change.
- After `remove_blocker` on such a link, the plan has to change too, or every later run reports a new dependency.

Revisit: if the board gets a request that adds a link, new dependencies can be added instead of reported; that changes `compare` in `crates/harbormaster/src/import.rs`.
