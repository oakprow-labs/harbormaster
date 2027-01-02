# 200. Eight more steps in the plan

Status: accepted, 2027-01-02.

## Context

The owner said yes on 2027-01-02 to more steps for agents, the dashboard and commands for a person. [plan.md](../plan.md) is the list people pick from, and adding an item needs the owner's OK.

## Decision

Add MCP-2, MCP-3, MCP-4, DASH-4, DASH-5, DASH-6, DASH-7 and CMD-1 under "No release set", with no release and no date. MCP-2, MCP-3, MCP-4 and CMD-1 each get their own ADR for the design details. DASH-2 stays open: its questions are not decided.

## Rejected

(Both are the author's own; no source gives them.)

- Lists with no limit on their size: a reply grows with the board, and an agent pays for all of it.
- Commands that free any claim: a person could take a task from another machine that is still working on it.

## Consequences

- When MCP-2 is built, the reply of `note_search` will change from a bare list to an object. The reply of `task_list` is already an object: it keeps `tasks`, gains the left-out count and the next page, and shows finished tasks only when asked.
- DASH-5 is built before DASH-6 but is not released before it.
- The new steps have no rows in the progress table.

Revisit: if 50 and 200 prove wrong in use, or a person must free a claim held by a machine that is gone before its time runs out; change the item in plan.md with the owner's OK, or the ADR of the step once it is written. Cheap to change until the step is released.
