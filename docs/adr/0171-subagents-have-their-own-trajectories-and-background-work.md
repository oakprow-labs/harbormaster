# 171. Subagents have their own trajectories and background work has an end of its own

Status: proposed, 2026-12-30.

## Context
The translator wrote the main conversation only. Lines of subagents were counted as unknown, and the end of background work was not written. The analyzer needs both: without them a background test that failed is not counted against its command. The message types of Claude Code (`agent_id`, `task_notification`, `task_started.is_backgrounded`, `tool_use_result`) are those of the [Agent SDK](https://code.claude.com/docs/en/agent-sdk/typescript).

## Decision
- A message with `agent_id`, or else `parent_tool_use_id`, belongs to the trajectory `<run id>/<that id>`. Its first event names the parent trajectory, the parent call if there is one, `subagent` as the reason and the agent's type. The prompt is not read.
- `task_notification` becomes an action `<task_id>-end`, named `task_end`, in the trajectory that started the task, or in the main one if that is not known. `stopped` has no outcome.
- A task that ends again, as a resumed subagent does, gets `<task_id>-end-2` and so on.
- A subagent gets its status from its notification or from the result of its call. One with no end gets the status of the run.
- A call is detached if its result has no structured part and it asked for `run_in_background`, is a `Monitor` call, or `task_started` says `is_backgrounded`. Its task id comes from `task_started`, if that was seen.
- At most 256 subagents, and 1,000 each of open calls, calls made by subagents and background tasks, are remembered. Lines of a further subagent are counted as unknown. Of the calls and tasks, the one noted longest ago is forgotten.
- `Translator` returns each event with its trajectory id.

## Rejected
- One id for every end of a task: a reader that joins records by id would drop the second outcome.
- Taking a result without a structured part as finished, also for a background call: a background test would count as a success.
- `lost` for a subagent with no end in a completed run: the analyzer would report an incomplete log for work that was only left running.
- Writing subagents into the main trajectory: the same command by two agents would count as one.

These alternatives are the author's own.

## Consequences
- A foreground subagent has a `task_end` action beside the result of its call, so it counts as one action more.
- Inside a subagent, a command moved to the background after it started reads as finished. If its task's end arrives, that is written too.
- A status can be written twice for a resumed subagent; the later one holds.
- If a line of a resumed subagent comes before the result of the call that resumed it, that result marks the subagent `completed` at once. It stays so if no notification follows.
- If a notification comes before the result of the background start, the analyzer does not join the two, and the failure is not counted against its command.
- Revisit: if the trial shows subagents reported as completed that never ended; give them `lost` in `Translator::finish`, and do not end a subagent on the result of `SendMessage`. Cheap to change.
- Revisit: if Claude Code gives subagent results a structured part; drop the rule on background calls in `Translator::results`. Cheap to change.
- Revisit: if real streams show a notification before its start's result; remember the end and write it after the start. Cheap to change.
