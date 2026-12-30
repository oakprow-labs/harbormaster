# 162. Read agent runs as ATIF 2 events logs, and flag them from outside

Status: proposed, 2026-12-30.

## Context

We want to notice an agent run that is stuck, from a record of what the agent did, without standing between the agent and anything it needs. Agent programs print their work in their own formats. [ATIF 2](https://github.com/harbor-framework/atif) is an open format for such runs, with an append-only form (events, one JSON record per line).

## Decision

**Shape.** A writer program turns what an agent program prints into one ATIF 2 events log for each run. A separate analyzer program reads logs and raises flags. They share the crate `harbormaster-atif`, which depends on no one agent program. Nothing goes to the board and nothing leaves the machine. None of the three is published. Names: `harbormaster-atif-writer`, `harbormaster-analyzer`.

**Source.** First only the line-by-line JSON that Claude Code prints with `-p --output-format stream-json --verbose` ([message types](https://code.claude.com/docs/en/agent-sdk/typescript)). The waker keeps that output, and standard error apart from it, in a folder of its own (`streams`, outside its state folder). A failure to write those files never ends an agent.

**Log.** `LOGS/<run id>/log.atif-e.jsonl`, only `meta` and `event` records. Event ids come from byte positions in the source, so a writer that was stopped translates again and continues after the last id in the log. Each subagent is a trajectory of its own. The end of a background task is a new action with the same `task_id`. Exit codes are not guessed from text. Our own fields are under `dev.oakprow.harbormaster`.

**What is kept.** In full: tool name, error mark, times, model, reported totals; file paths, masked. Also the agent name and version, the work folder, and the session and task names. Masked and cut: shell commands, output of shell commands and of failed actions, the agent's own text, and the other arguments of tool calls (first 20 top-level fields, 200 bytes each). Only the size: other output, contents of writes and edits. Not kept: prompts, reasoning, system text, images. "Prompts" means the messages given to a run or a subagent. A text that reaches a tool as an argument, such as the prompt given to a subagent, a search query or a message to send, counts as an argument: its start is kept. Secrets are masked before text is cut, and each mask, cut and omission is marked with `modified_fields`. Masking cannot find every secret. The raw output is not masked; only the same user can read it, and it is deleted once the log is finished and synced.

**Limits.** 32 MiB for the raw output of one run and for one log; 256 MiB and 100 folders for all raw output; ended logs are kept 14 days and at most 1 GiB together. Folders are 0700 and files 0600.

**Flags, first version.** `repeat-failure` (the same action failed 4 times with no success of it and no file change in between), `fix-loop` (10 times with no success of it), `log-incomplete`. A result without an error mark counts as success (a reading of our own: the message types above do not say what a missing mark means), a background start as unknown. Unknown never raises or resets a count. No text in a log decides anything, and no path a log names is opened. Flags go to a file beside the log; standard output of a service carries no commands, paths or texts.

**Reading (this PR).**
- Any `ATIF-v2.x` events document; line 1 must be `meta`. Anything else is one error.
- Lines of at least 16 MiB, the least the spec asks. A longer line is skipped without being held, and reported.
- An unfinished last line is held back and given once it has ended, so one reader serves a growing log.
- A missing or wrongly typed field reads as missing, whole numbers may be text, unknown fields and record types are passed over, a line that is no record is reported.
- Actions are read both on their own and inside a step.
- The hand-written logs in `crates/atif/tests/data` are the contract between writer and analyzer.

## Rejected

- Every flag and a second agent program at once: more reviews before anything runs, and limits nobody has measured.
- Notes on the board in the first version: they stay for good, everybody can read them, and false alarms are not measured.
- Raw output, logs and flags in one folder, or raw output in the waker's state folder: removal would delete logs early, or a full disk would stop the waker.
- A number of raw folders for each session: it gives no total limit.
- ATIF `extension` records for gaps: they have no event id, so a restart could double or lose them.
- Token counts on each step: the source's per-message counts are not reliable enough.
- The reported cost as ATIF's own total: it includes subagents and earlier spend of a resumed session.
- A keyed hash of the full arguments: the logged text and sizes are enough to compare actions. Two very long commands that differ only in the cut middle and have the same size look the same.
- Exit codes guessed from output text: the text would decide.
- The writer as a wrapper around the agent, or the waker writing ATIF itself.
- Saved transcripts, hooks, telemetry or a proxy as the source: an internal format, setup in every agent, a network listener, or no view of shell commands.
- A position file for the writer: it could disagree with the log.
- Building consolidated steps from events: no flag needs it.
- tokio, `regex` or file notifications in the new programs.
- One program for writer and analyzer: a log that stops the analyzer would stop the writing.
- A strict reader that fails on a wrong type: one odd field from another tool would hide a whole run.

Where no public page is named as the reason, these are the author's own or come from reviews of the design.

## Consequences

- A rewind or retry (`branch`) in another tool's log is not followed; events are given in file order.
- A line is first read whole into a tree of values, unused fields too, and then into the types. One line of 16 MiB made of many small values takes far more than its size while it is read: about 160 times for a step whose actions are all `{}`, so about 2.7 GB (measured up to 6 MiB in a debug build and extrapolated). The limit on a line bounds this, but not tightly.
- Each level of `canonical.multi` copies what is below it again, so deep nesting is slow: one 16 MiB line with 40 levels took at least 24 s in a debug build, against 1.5 s without nesting.
- A last record without a line end is never given, and the caller cannot tell it from a log that is still growing. A finished log from another tool that lacks the final line end loses its last record.
- A line with a lone surrogate escape (such as `"\ud83d"`, a text cut inside an emoji), a number such as 1e999, or nesting deeper than the JSON parser allows is reported as unreadable as a whole, even if the odd value is in a field that is not used.
- What the agent does outside its printed output is not seen. An agent runs as the same user as its logs and can change them: the flags find accidents, not attackers.
- Gates that block work are a later, separate decision and program.
- The limits and the counts 4 and 10 are starting values, not measurements.

Revisit: if a trial shows many false alarms or missed loops; the limits are constants in the analyzer and writer and are cheap to change. If other agent programs are added; each is a new translator in the writer, and the log format stays. If the memory or time for one line is too much for the analyzer; the reader can skip unused fields without building them, limit the number of values in a line, or convert nested values without copying them, all inside the crate. If finished logs without a final line end turn up; the reader can get a way to ask for the held-back rest. The label and field names in the log are costly to change, because old logs keep them.
