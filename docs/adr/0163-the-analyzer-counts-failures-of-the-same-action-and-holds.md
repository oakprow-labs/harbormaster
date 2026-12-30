# 163. The analyzer counts failures of the same action and holds little text

Status: proposed, 2026-12-30.

## Context

- A log may be written or changed by an attacker. Nothing in it may steer, crash or fill the analyzer, or reach a terminal as it is.
- The result of an action often comes in a later record that names neither the tool nor the command.
- Claude Code gives no exit code, and a background start looks like a success.
- A 16 MiB line of millions of small JSON values took 2.6 GB of memory when parsed.

## Decision

- `harbormaster-analyzer check LOG` reads one ATIF 2 events log. The rules use no clock, disk or network.
- An action failed if it has `errored: true`, an `error` or a canonical exit code other than 0. It succeeded if it has `errored: false` or exit code 0 and is not a background start. Else it is unknown, which neither counts nor resets.
- A later action with the same `task_id` and an outcome ends a background task and counts for the action that started it. The call that only reported the end is then not counted; without an outcome it is one more unknown action.
- Two actions are the same in one trajectory if they have the same shell command and noted size of it, or else the same name, logged arguments and noted argument sizes. The name and the arguments may come in different records. An action with neither arguments nor sizes is never compared. Keys are hashes with a random key.
- `repeat-failure` at 4 failures, reset by a success of the action or any successful file change. `fix-loop` at 10, reset only by a success of the action. `log-incomplete` for a cut, a lost run, a line that is too long, 10 unreadable lines or a limit of the analyzer. Each once per run.
- The reader does not parse a line with more than 100,000 JSON values. It counts them first and treats the line as too long.
- At most 1,000 keys of failed actions, 1,000 open actions, 1,000 background tasks and 1,000 finished action ids. The one put in or changed longest ago is forgotten first. Forgetting a finished id is not a gap.
- Open actions and tasks keep their name and command, escaped to printable ASCII and cut to 100 characters.
- Flags are JSON lines. Exit code 0 without flags, 1 with flags, 2 if the log cannot be read. Flags found before an error are still printed.

## Rejected

These alternatives are the author's own; no outside source gives them.

- Keeping no text until an action is flagged: the record that brings the failure does not name the command.
- Comparing shell commands by their text alone: two long commands cut to the same text but of different sizes would count as one.
- Comparing all arguments of a shell command: its description and time limit change often.
- A flag for each looping action: a hostile log could then make the output grow without end.
- Counting a background start as a success: it would reset a count before the task has run.
- Limiting only the actions and parts taken from a line: the JSON tree is built before that, so memory would still grow with the number of values.
- A lower limit on the bytes of a line: the ATIF spec asks readers to take 16 MiB.

## Consequences

- An agent program whose tool for watching a background task reports the task id and an outcome would end the task early.
- A record that repeats a finished action after 1,000 others is counted again.
- Edits made through shell commands are not seen as file changes.
- A line of more than 100,000 values is skipped, even if it is a good record. The most memory measured for one line is about 90 MB.
- Revisit: a real writer makes lines of more than 100,000 values; raise `MAX_LINE_VALUES` in `crates/atif/src/read.rs` and measure again.
- Revisit: the trial shows that 4 or 10 give too many false alarms or misses; change the two constants in `crates/analyzer/src/rules.rs`.
- Revisit: a second looping action in one run is missed in practice; raise each flag once per action, with a cap, in `rules.rs`.
