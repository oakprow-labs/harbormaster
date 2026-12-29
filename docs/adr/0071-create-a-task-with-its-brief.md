# 0071. Create a task with its brief, and let the caller ask again

Status: proposed, 2026-12-23.

## Context
- `insert_task` stores only an id and a title. The columns for a brief (the written instructions), a repo, an assignee and a maker exist since [ADR 0062](0062-times-and-task-columns.md), but nothing sets them on a new task.
- A repeated `insert_task` is an error, whether or not the first one was the same. A caller whose connection broke before the reply cannot tell "my task is stored" from "someone else has this id".

## Decision
`Store::create_task(&NewTask, now) -> Created { created: bool }`, on both backends:

- It adds an open task at version 0. `created_at` and `updated_at` are `now` (ADR 0062).
- **Asking again is safe.** If the id has a task with the same title, brief, repo and `created_by`, the answer is `created: false` and nothing changes, also when the task was claimed or finished since. If one of the four differs, the call is refused with the new code word `already_exists`, and the text names the field.
- The four fields never change. A worker that has read a brief can rely on it.
- The assignee is not compared, so that a later change of assignee does not turn a retry into a refusal. It is a label: anyone can claim the task.
- Limits, refused as `invalid` ([ADR 0060](0060-refusal-codes-and-portable-text.md)) and never cut to fit:
  - `brief`: 1 to 32,768 bytes of UTF-8;
  - `created_by`, `repo`, `assignee`: 1 to 200 bytes, no [white space](https://doc.rust-lang.org/std/primitive.char.html#method.is_whitespace) or [control characters](https://doc.rust-lang.org/std/primitive.char.html#method.is_control), and text on both sides of every `/`. `pc/alice` is a name; `pc/` is not. Upper and lower case differ.
- `insert_task` stays as it is. It makes a task without a maker, so `create_task` on such an id is `already_exists`.

One statement decides who made the task: `INSERT ... ON CONFLICT (id) DO NOTHING` ([Postgres](https://www.postgresql.org/docs/18/sql-insert.html); Turso takes the [SQLite](https://sqlite.org/lang_upsert.html) form). If it adds no row, a second statement reads the task that is there and compares. The two need no transaction, because the compared fields never change and no operation deletes a task.

`NewTask` and `Created` are `#[non_exhaustive]`, so a later field breaks no caller.

## Breaks
Whoever has their own `Store` in Rust must add the method. No request, reply or table changes: the server and the client get `create_task` in a later change.

## Rejected
- More fields on `insert_task`: a server without them ignores what it does not know, so it would answer `ok` and drop the brief.
- An error for every repeat, as `insert_task` has: the caller would have to read the task and compare it.
- `created: false` for any task with that id: a caller would take another task for its own.
- Comparing the assignee too: see above.
- A brief that can be edited: a worker could be following text that has changed. A correction belongs in a note.
- Cutting a brief that is too long: the worker would not know that the end is missing.

## Consequences
- Two names that only look alike, for example with a zero-width character, are two names.
- A name is what the caller says. Nothing checks it (there is no authentication yet).

Tests: the contract in `crewlog/tests/common/mod.rs` on Turso, MVCC and Postgres; six creators of one id at once in `crewlog/tests/claim_races.rs`.

Revisit: raise a limit if real briefs or names reach it. That breaks nobody; lowering one would.

Edit (2026-12-24): the assignee is no longer only a label. Since [ADR 0065](0065-a-task-for-someone-is-kept-for-them.md) only whom a task is for can claim it, and `assign_task` changes that.

Edit (2026-12-24): `Created` has a second field, `new_repo`: whether the name of the repo may be misspelled ([ADR 0066](0066-a-repo-can-limit-its-claims.md)).

Edit (2026-12-24): `NewTask` has a new field, `blocked_by`: the tasks that must be `done` before this one goes on ([ADR 0067](0067-a-task-can-wait-for-other-tasks.md)). Like the assignee it is not compared when a request is repeated. Two more refusals are possible: `no_such_task` for a blocker that does not exist, and `has_links` for an id that a deleted task left in a link. A task with blockers is written in a transaction, all of it or nothing.
