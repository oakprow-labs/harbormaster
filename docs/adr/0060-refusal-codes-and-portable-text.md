# 0060. Refusals carry a code, and both backends refuse the same text

Status: accepted, 2026-12-22.

## Context
- Every error was a sentence. A program could not tell a request that will never work from one worth sending again.
- Turso stores text that Postgres does not: the character U+0000, and ids too long for an index entry. A claim by an owner with U+0000 in its name was accepted on Turso and refused by Postgres. A note cannot be edited and a finished task is final, so one such row would stay in the way of moving a board to Postgres.

## Decision
- A refusal with a code is `{"error": "<text>", "code": "<word>"}`: asking again will not cure it, and the connection stays usable. The one word so far is `invalid`. Other errors have no `code`, and some of them are lasting too.
- In Rust it is `Error::Refused { code, message }`, in `crewlog` and in the client. Both `Error` types are `#[non_exhaustive]`. A client must take a word it does not know as a plain error.
- Both backends refuse, as `invalid` and before writing anything:
  - U+0000 in text that would be stored: a note's `id`, `author`, `kind` and `body`, a task's `id` and `title`, and the `owner` of a claim or takeover;
  - a new note or task `id` over 1,024 bytes.
- Rows already stored are not touched and can still be read, renewed and ended. Text that is only used to find a row is not checked.

## Rejected
- Checking only on Postgres: the problem would first show on the day of a move.
- Removing the character quietly: what is stored would differ from what was sent.
- `false` with a reason: a caller that reads only the `false` would try again.
- One error variant per reason: every new reason would extend both libraries.

## Consequences
- Input that Turso accepted is now an error, including a retry of an insert that an older version took.
- Older clients read only `error`, so they show the text as before.
- Revisit: the id limit can be raised up to what a Postgres index holds, which breaks nobody.

Edit (2026-12-24): a code can also mean "not now". `repo_full` ([ADR 0066](0066-a-repo-can-limit-its-claims.md)) passes when a lease ends, and its text says when that is. So "asking again will not cure it" is now "asking again at once will not help; the text says what has to change".

Edit (2026-12-26): a correction to when `repo_full` passes. It passes when enough claims of the repo have ended, and its text names the next lease to end, if a claim there has one. For a paused repo it passes only when the limit is raised, and its text names no lease.

Edit (2026-12-26): for a paused repo, `repo_full` passes when its limit is raised or taken away.

Edit (2026-12-26): `waiting` ([ADR 0067](0067-a-task-can-wait-for-other-tasks.md)) can pass by itself too, once every blocker of the task is `done`; its text names at most five of those that are not. If one is `failed` or `missing`, its link has to be removed first.

Edit (2026-12-29): how search treats a note stored before this rule whose `body` holds U+0000, which only Turso can have. `search_notes` finds a keyword anywhere in it, also after that character, since it uses `instr` ([ADR 0011](0011-note-search.md)). `search_notes_pattern` stays with the database's `LIKE`, which reads such a body only up to the first U+0000. Rejected: a second `LIKE` in Rust for these notes, which would have to agree with the database's for ever, for a rare kind of old row; and taking the character out with Turso's `replace()`, which returns the text unchanged if what it looks for starts with U+0000.
