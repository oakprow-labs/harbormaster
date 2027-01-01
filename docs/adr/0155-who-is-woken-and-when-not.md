# 155. Who is woken, and when nobody is

Status: proposed, 2026-12-28.

## Context

- Nothing tells an agent that the board has work for it. A program on the agent's machine could start it.
- Agents that can wake each other can do so for ever. The first requirement is that this cannot happen, so whenever something is not known, nobody is started.
- A note's `task` and `received_at` are in the answer to a search ([ADR 0081](0081-notes-by-task.md), [ADR 0062](0062-times-and-task-columns.md)), so a waker can tell what a ping is about without another request.

## Decision

**A program of its own**, `harbormaster-waker` in `crates/waker`, not published. It is a client only. This part has its rules and its state and starts nobody.

**What wakes a session**
- An open task whose assignee is exactly the session. A task for the bare machine wakes only a session with `machine-tasks = yes`, at most one for each machine.
- A ping: a note that starts with `@` and the exact name, ended by white space, `:`, `,` or the end. A session's own note never wakes it.
- The first time a waker sees a session, the pings that are there count as handled. This holds also for a session that is added to the config later.

**The rules are one function** without a clock, a disk or a connection. It gives at most one start and the state that has the start in it already. The caller writes the state, then starts. A crash between the two can lose a wake but never repeats one.

| Limit | Default |
|---|---|
| Runs of a session at one time | 1; what comes meanwhile is put together |
| Runs of a session in 60 minutes | 6 |
| Runs of all sessions of one waker in 60 minutes | 20 |
| Runs in 60 minutes that a ping about no task had a part in | 2 |
| Pings on one task, by and for anybody | the tenth still starts, the eleventh does not |
| Starts because of one open task at one version | 3 |
| Failures in a row | waits of 1, 2, 4, 8 minutes and so on up to an hour; after 5 a person has to reset it |

- Each limit holds at its edge: times are whole seconds, so a run still counts exactly 3600 seconds after it. A run whose time is later than the clock counts too, because the clock was set back.
- The pings on a task are counted on the board, so the limit also holds between two machines. A task whose pings nobody counted starts nobody.
- One run stands for all that waits for the session, but only the task it names is charged with a start. The task with the fewest starts is named first.
- When several sessions wait, the one whose last start is longest ago goes first, so one session cannot use up the limit for all.

**The same ping twice** is the same author, task and text (without white space at the ends), whatever the note's id. For each session 5,000 different pings are remembered, by a hash of these three and with the arrival of the last copy. After that the ones whose last copy arrived first are forgotten, and no ping for the session that arrived then or before starts it. The same text in a later note counts as new again; the other limits still hold.

**A ping is good for one start,** also if the run fails. An open task is tried again, up to its limit.

**The switch** is a task with the fixed id `harbormaster-waker-switch`. Waking is allowed only while it is there and `open`. Once a waker has seen anything else it stays stopped, in its state file too, until a person starts it again. If the board gives no answer nobody is started, but the waker does not stay stopped because of it.

**The state file** has a line with the format's number, a line with a hash, and JSON. The hash is 128-bit FNV-1a ([RFC 9923](https://www.rfc-editor.org/rfc/rfc9923)). It finds accidents and edits by hand, not an attacker. Each write goes to a new file that is synced and renamed, then the folder is synced. The lock is on a file beside it, because each write replaces the state file.

**The config** gives a program as a whole path and one argument on each `arg` line. No shell reads them, and nothing from the board goes into them. Session names are ASCII, so that two names that look the same are the same.

## Rejected

All of these are the author's own.

- Waking inside the server: the server would start programs, and only on its own machine.
- Reading "nothing is known" as an empty state when the file is damaged: everything on the board could start again.
- Remembering pings by note id: the same handoff posted twice would start two runs.
- Remembering the pings of all sessions in one list: many pings for one session would make the waker forget those of another. A copy could then start the other session again, and a ping that waits for it could be lost.
- Charging every waiting task with a start: with five tasks, three runs would use up all of them although each run may do only one.
- Counting only the pings that this waker has seen: two wakers would each allow ten.
- Staying stopped after a lost connection: each short failure would need a person on each machine.
- A quoting rule for one line with the whole command: it invites shell habits, and a mistake in it changes what is started.
- The standard library's hasher: its results may change with a Rust release, and these are on disk.

## Consequences

- There is no login yet, so anyone who can reach the board can ping a listed session. A ping gives no permission.
- Pings with new words each time, or on a new task each time, are not seen as repeats. The hourly limits hold them.
- A clock that is set forward by an hour frees the hourly limits early. One that is set back holds longer.
- If the state file is deleted, the next start is a first one: old pings start nobody, but the counts begin again, and so does a waker that was stopped, if the switch is on.
- Pings that wait while a session may not run become one run later. One case loses them: a ping is held back by its own limit while so many newer ones for the same session are handled that it counts as too old. It then starts nobody, and this is not reported.
- A run that was going when the waker died is still marked as running. How that mark is cleared comes with the part that starts programs.
- The search for pings and the count of a task's pings each read every note on the board.
- On Windows the folder is not synced, so the last write may be lost if the power fails.

Tests: `crates/waker/tests`, with a file of format 1 that has to stay readable. That a write survives a power failure is not tested.

Revisit: a request that lists only the notes from a given moment on should replace the search; the change is in `ping.rs` and the polling loop. The limits are defaults in `config.rs` and cheap to change. A change to the state file needs a new number, and an older file is then refused unless it is converted.

Edit (2027-01-01): a task that the session has claimed itself, and whose claim has ended, now starts an agent too, one minute after the end by the server's clock. Only an open task or a ping did before.

Edit (2026-12-30): of copies of one ping, the first with a time of arrival stands for all. Until now a copy without one, from before the server kept that time, came first, and then the later copy started nobody.
