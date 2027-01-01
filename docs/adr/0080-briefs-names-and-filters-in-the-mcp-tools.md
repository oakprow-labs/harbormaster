# 0080. Briefs, names and list filters in the MCP tools

Status: proposed, 2026-12-23.

## Context
- The server stores a task's brief, repo, assignee and maker ([ADR 0071](0071-create-a-task-with-its-brief.md), [ADR 0076](0076-create-task-refuses-unknown-fields.md)), and a claim through MCP hands the brief over ([ADR 0078](0078-a-brief-goes-only-to-a-client-that-shows-it.md)). But the MCP tool `task_create` sets only a title, so an agent cannot write a brief.
- Agents make up their own names, such as `alice`. From 0.3.0 each machine gets a token ([ADR 0054](0054-release-order.md)). A name without a machine cannot be matched to one.
- `task_list` shows every task of every repo.

## Decision
**`task_create {title, created_by, brief?, repo?, assignee?, id?}`** answers `{"id", "created"}`.
- `created_by` is new and required.
- With an `id` of its own a caller can repeat the call after a lost answer: `created` is then false if the task was already there. Without one the MCP server makes up an id, as before.
- It sends `create_task`. A server from before that request makes no task, and the agent is told to have the server upgraded.

**Names.** `created_by` here and `owner` in `task_claim` must be `machine/session`, for example `pc/alice`: a name by the rule of ADR 0071 with at least one `/`. Anything else is an error that shows the form, and nothing is sent. The other tools take any name, so a claim made under an older name can still be renewed, ended and written under. The server is as tolerant as before.

**`task_list`** can also filter by `repo` (the exact name) and by `for`, a name. A task for `pc` is for `pc` and for every session on it, so `for: "pc/alice"` finds the tasks for `pc` and for `pc/alice`, and not those for `pc2` or `pc/bob`. The MCP server picks the rows out of the server's answer; no request changes.

**Arguments these two tools do not know are errors** that name the argument, for the reason in ADR 0076: a misspelled `brief` would be lost, and a misspelled filter would show every task as if it had been applied. An empty optional argument is an error too.

**The skill** says how to name yourself, where to look first, to follow the brief, and to pick another task at random when a claim comes second.

## Rejected
- `created_by` filled in by the MCP server from the host name: every session on a machine would be the same maker, and in a container the host name is random.
- The form of names checked by the server: it breaks every other client, and claims that are held now.
- Filters as new fields of `list_tasks`: an older server ignores them and sends every task as if they were filtered.
- `for` that also finds tasks with no assignee: that is most of a board on which few tasks are addressed. The rows show `assignee`.
- `for: "pc"` that also finds the tasks for `pc/alice`: those are for one session, not for all of the machine.
- `insert_task` on an older server: it loses the brief.
- Refusing unknown arguments in all eleven tools: it could break calls that work today, and nothing else changes in those tools.

## Consequences
- An agent whose habits or skill are older gets an error from `task_create` and `task_claim`, and can correct the call from its text.
- A holder with an older name whose lease has ended has to claim the task again under a new name.
- A name is still only what the caller says. `PC/alice` and `pc/alice` are two names.
- The rule for names is now in two places. A test compares what `task_claim` takes with what the server takes from a maker.
- The list of tools is longer: 3,850 bytes, was 3,010.
- `harbormaster-mcp` still reads the whole list from the server, briefs left out.
- The tunnel trial script (`scripts/tunnel_trial.py`) names its sessions `trial/a` and `trial/b` and sends `created_by`. CI does not run its tests, so a later change to the tools can break it unnoticed.

Tests: `mcp/tests/spec.rs`, `mcp/tests/mcp.rs` and `mcp/tests/skill.rs`.

Revisit: filter in the server if long lists become slow, with a new request, because of older servers. The other tools can refuse unknown arguments later, when a break is due anyway.

Edit (2026-12-24): the tools that refuse unknown arguments now ignore one, `wait_for_previous`, because Gemini CLI adds it to every tool ([ADR 0086](0086-null-and-an-argument-a-client-adds.md)).

Edit (2027-01-01): on a server with a list of tokens the server now checks which machine a name belongs to, though still not that it has a session: `owner`, `created_by` and a note's `author` must be the token's machine or start with it and `/` ([ADR 0200](0200-a-token-writes-only-under-its-machines-name.md)). A claim held under another name can then no longer be renewed or ended. Without a list the server is as tolerant as before.
