# 202. Health checks and check-ins

Status: accepted, 2027-01-02.

## Context

A claim ends after 15 minutes unless the agent asked for more. The board cannot tell a busy agent that forgot to renew from one that hangs. The owner said yes on 2027-01-02 to adding steps for this to [plan.md](../plan.md) (HEALTH-1 to HEALTH-8).

## Decision

For the runs the waker started, in this order:

1. Look without asking: new output, open tool calls, processes, and the agent's own claims, renewals and notes. Printed text is never shown or sent.
2. Ask once, after 15 minutes without a sign, with a note that starts no run.
3. Flag after 30 more minutes without a sign, let the claim run out, and keep the logs of the last three runs.

Nothing is ever stopped or started because of silence. Agents check in with a line of progress. The claim of a busy agent is kept, never renewed past the run's time limit. A tool call without a result counts as busy for its first hour only.

Through the waker, a hanging agent holds its task for at most about 60 minutes after its last sign (15 quiet, 30 to answer, 15 of claim). If it hangs inside an open command, about 120 minutes after that command began. Each can be up to a minute more, as the waker looks once a minute. A longer claim, set by the agent or with the task, stands.

## Rejected

(All are the author's own; no published source gives them.)

- Asking first: an agent in a long step reads nothing, and looking costs it nothing.
- Stopping or restarting a silent agent: silence does not prove that it hangs, and stopping loses work.
- Keeping a claim with no limit: an agent in a loop would hold its task for ever.
- Showing what the agent printed: it may hold secrets.

## Consequences

- An agent started by hand gets check-ins and reminders only.
- Waiting on something outside may not count as work: a command in the background that only waits, or any waiting command without `stream = claude`. Such an agent can be flagged and lose its task.
- Once a flagged agent's claim has ended and its run is over, the waker may start the session again under the rule that is there today (ADR 0192). Silence alone never does.
- A loop looks busy and keeps the claim until the run's time limit.
- A busy agent can still lose its claim if the waker restarts, the board cannot be reached or the computer sleeps.
- The ADRs of HEALTH-4 and HEALTH-5 settle what happens to renewals and an open question after a failed look.

Revisit: the 15, 30 or 60 minutes prove wrong in use; change the constants in the waker and their tests. Cheap to change. A claim length stored with a task (HEALTH-7) is not: it stays in the database and the protocol.
