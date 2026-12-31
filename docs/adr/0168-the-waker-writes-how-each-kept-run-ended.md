# 168. The waker writes how each kept run ended

Status: proposed, 2026-12-30.

## Context

A program that follows the stream of a run (ADR 0164 has the file's form) has to know when the stream is complete and how the run ended. The waker is the one that sees both. It may be killed at any time, and a full disk or a removed folder must not end agents (ADR 0156).

## Decision

- `end.json` is written for a run that has a stream folder: `completed`, `failed` (also over the time limit), `cancelled` (the waker ended it as it ended itself) or `lost`, and `cut`.
- `cut` is true if the output passed its limit, a write or read of it failed, or the reading was stopped before the end. The stopped reading is waited for, so no byte comes after `end.json`.
- It is written to `end.json.new`, synced and renamed. Removal of a run folder deletes `end.json.new` too.
- It is written before the state says that the run is over. A waker that dies in between finds it there.
- A run of an earlier waker gets `lost` and `cut: true`, whatever this waker then sees or does to it. Its folder is the one named for the session and the start time in the state. An end that is there is not replaced by `lost`.
- A failed write is one line in the log. A folder that is gone is not said.

## Rejected

- Finding a lost run's folder as the newest one of the session without `end.json`: after a waker died between the end and the state, or after a run that had no stream, it names an older run.
- Writing `end.json` after the state: a waker killed in between would leave a finished run with no end for good.
- Removing only the three earlier names: a half-written end would keep its folder for ever.
- `failed` or `cancelled` for a run of an earlier waker that this one ends: nobody read its output to the end, and `lost` says that.

## Consequences

- A run can be left without `end.json`: the state or the write failed, `stop --now` or `forget-run` took the run of a killed waker out of the state, or the run was not over when the waker stopped waiting and no later waker saw it. A reader needs a time limit of its own, for which `about.json` has the latest end.
- The folder itself is not synced after the rename, so a power loss can lose `end.json`.
- The sync is done on the waker's loop, once for each run with a stream.
- Revisit: a slow disk holds up the waker; move the write into the task that watches the run, in `waker.rs`. Cheap to change.
