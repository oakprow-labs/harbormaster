# 215. The import reports what differs and never removes a link

Status: proposed, 2026-12-30. Builds on [ADR 0133](0133-plan-file-with-one-item-per-step.md) and [ADR 0071](0071-create-a-task-with-its-brief.md).

## Context

IMPORT-2 puts the open items of a plan on the board, and may run again after the plan has changed. The board may have changed too: workers, other people and other imports act on it. No request adds a link to a task that exists.

## Decision

- The import makes tasks and writes notes. It never removes a link. A link that the plan no longer makes, because the item no longer names it or the ticked item it names has a `cancelled` task, is reported unless its blocker is `done`.
- A reported item is left as it was, or not made, except in the next case. The others are imported, and the command exits 1. An item that depends on one that has no task is reported too.
- A new item that depends on an item that does not count as finished, and whose task is `cancelled`, is still made and linked, as the plan says. The item is unticked, or ticked but not accepted by the reader. One line names the new task and every such task: `ID was made, but it waits for a cancelled task: DEP, DEP`. The command exits 1. A later run does not report it again.
- A problem from the reader makes the command exit 1 as well. The items the reader accepts are still imported.
- A dependency counts as finished only if the reader accepts its item, the item is ticked and its task, if the import made one, is `done` or `cancelled`.
- A ticked item with a `cancelled` task is not reported: a person ended that task, and the plan says the step is done. A task that still waits for it is reported, since it would wait for ever.
- The maker of the tasks and the author of the notes is `harbormaster`. A task of anyone else with an item's ID is not touched or linked to. It is reported if the item is not ticked. A ticked item with such a task is not reported and counts as finished.
- A task has the item's title as its `title` and the item's text as its `brief`. It has no repo.
- Only an unticked item whose task is not `done` is compared with its task. A task that is `done` gets no note and no report, whatever changed in the plan. Neither does a ticked item whose task is `done` or `cancelled`.
- A note is written if the item differs from the newest import note on the task, or from the task if there is none. Its body is the new text. If the title differs from the task's or from the last one noted, the body is "The plan changed the title to: ", the title, a blank line and the text. A later run splits the body there. Its id is made of the task, the title, the text and the id of the note before. Its time is at least one second later than that note's.
- If `create_task` answers `created: false`, the task is read and compared like one that was there at the start.
- Before the first write the import asks `list_repos`. Servers without links do not have it.
- The last line is `tasks made: N, notes written: N, items left unchanged: N`. The third number is every other item, also one that was reported, refused by the server or not accepted by the reader. A run that stops early does not print it.
- A file with no item and no problem, such as an empty one, gives three zeros and exit 0.
- If the server answers that a listed task is not there, its item counts as unchanged, without a report.
- `import-plan <address>` was read as a database URL and a listen address before. It is now this command.

## Decided for the whole feature

This covers the reader of a plan file and the command.

- **Names:** the command `harbormaster import-plan <address>`, which reads the plan from standard input; in the `harbormaster` library `plan::read`, `Plan`, `Item` and `Problem`. It reads only the form of the plan guide ([ADR 0133](0133-plan-file-with-one-item-per-step.md)).
- **Stored for good:** the task's id is the item's ID, its maker is `harbormaster`, it names no repo, and the title is the task's `title` and the text its `brief`. A change of the plan is a note by `harbormaster`, of the kind `observation`, whose id starts with `plan-`. A note on a changed title is "The plan changed the title to: ", the title, a blank line and the text.
- **One plan for each board.** The maker and the ID are all that a later run knows its tasks by. Rejected: a name of the plan in the id or the maker.
- **No repo,** so these tasks count against no limit of a repo and are shown no lessons. Rejected: one repo for all, as an argument; it can be added for new tasks.
- **One code fence or HTML comment line** anywhere makes every item not importable, so nothing is imported.
- **The reader does not skip in silence what looks like a step or a dependency line.** A line that begins with `_depends`, in any case and also after spaces, and not with `_Depends on:`, is a `bad dependency line`. A checkbox is reported as not an item also if a no-break or zero-width space or a block quote mark comes before it. So is one with a space inside its brackets or with other space before its `[`, and an indented one that is in no item. A numbered entry with a box, such as `1. [ ]`, counts too. A digit between the brackets, as in `1. [1]`, makes a reference and not a box. An indented box inside an item is part of its text. An indented link is not reported.
- **A bare carriage return ends a line,** as CR LF and LF do.
- **It reports and repairs little:** a changed text becomes a note, and no link of an existing task is added or removed. Anything reported makes the command exit 1, after the other items went in.
- **A ticked item counts as finished** if it has no task, or its task is `done` or `cancelled`. A new task that depends on it is then ready at once, and a task that already waits for a cancelled one goes on waiting and is reported until somebody removes the link. While the item's own task goes on, the item is reported and does not count as finished.

## Rejected

All of these are the author's own.

- Removing a link that the plan no longer names: a task could be claimed before what it waits for is done, for a mistake in the plan or a task that somebody else made.
- Stopping the whole import for one reported item: since no request adds a link, one new dependency would keep every later item out.
- Saying nothing when a new task is linked to a `cancelled` one: it would wait for ever and nobody would know.
- Reporting a `cancelled` task of a ticked item by itself: nothing the plan can say would settle it.
- Exit 0 when the reader skips some items: a script could not tell that part of the plan is missing from the board.
- A note id made of the title and text alone: a text that comes back would write no note.
- Checking the server's limits before sending: the limits would be kept in two places.
- A second name, `import`, for the command.

## Consequences

- A link that the plan no longer makes stays until a person removes it.
- A later run finds its own tasks and notes by what the import stores, so these cannot change: the item's ID as the task's id, `harbormaster` as `created_by` and as `author`, note ids that start with `plan-`, and the words "The plan changed the title to: ".
- Note times can be a little ahead of the clock if a task gets several notes in one second.
- A line further from the form, such as `_Depend on: B._`, is plain text. If the item has no other dependency line, its task can be ready at once.

Revisit: if the board gets a request that adds a link, the import can add new dependencies instead of reporting them; that changes `compare` in `crates/harbormaster/src/import.rs`. If plans of several repos share a board, the command needs a repo argument, which can be added without breaking a caller.
