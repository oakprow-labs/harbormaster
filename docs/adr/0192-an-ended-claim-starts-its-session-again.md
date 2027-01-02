# 192. An ended claim starts its session again

Status: accepted, 2027-01-01. Adds to ADR 0155.

## Context
The waker counted only open tasks. A task whose agent claimed it and died stayed `claimed`, so nobody was started again. A lease end is a time on the server's clock, and the waker may run on a machine whose clock differs. A look is several requests, and a task can change between them.

## Decision
- A task that is for a session, claimed by that same session, counts as work once `lease_until` is at least 60 seconds behind the server's clock.
- `list_tasks` takes `with_time`; with it the reply has `time`, read before the tasks. The client has `list_tasks_with_time`.
- Without `time`, as from an older server, no claim counts as ended.
- A claim by a listed session takes the task's count of starts to its new version, so `starts-per-task` bounds an agent that dies every time.
- A claim by any other session, on a task for nobody, or without a lease starts nobody.
- Claimed tasks are asked for before open ones. A task in both lists counts by its higher version, and by its claim at the same version.
- Right before a start the chosen task is read again with `get_task`. If its state, version, owner, assignee or lease end changed, the waker waits for the next look.

## Rejected
- Judging the end by the waker's clock with a margin: a clock ahead by more than the margin would start a second agent beside a live claim.
- A mark on each task, computed by the server, saying that its claim ended: it fixes the margin in the server and does not help to carry the count of starts.
- One `list_tasks` request without a state: done and failed tasks would make every look grow without end.
- A new operation for ended claims: an older server answers it with an error, which the waker would have to tell apart from other errors.
- Starting the count again at each version, as for open tasks: a takeover raises the version, so the limit would never be reached.
- Only naming the gap between the look and the start as a known limit: the look includes note searches and can be long.

## Consequences
- A task of a dead agent waits until its claim ends, at most 8 hours after the last claim or renewal.
- Ended claims that are already on a board start agents once the waker is updated.
- A release still starts the count again, as before.
- If a person gives a used-up task out again and the session claims it before the waker has started anyone for that version, the old count is carried over and the task is held. Giving it out again clears that.
- A claim made between the last read of a task and the start of its agent is not seen.
- Revisit: if a minute is too short or too long, change `ENDED_CLAIM_MARGIN` in the waker's rules; it breaks nobody. Removing `with_time` or `list_tasks_with_time` after a release would break callers.
