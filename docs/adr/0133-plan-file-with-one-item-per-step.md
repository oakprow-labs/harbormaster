# 133. A plan file with one item per step

Status: proposed, 2026-12-26.

## Context
The owner asked for a current list of work that people pick from and that a later command imports as board tasks. The [roadmap](../roadmap.md) keeps the order and the reasons, [ADR 0054](0054-release-order.md) sets the release order, and the older plan files cover one release each.

## Decision
- `docs/plan.md` holds one item per step: a checkbox with an ID and a title, one to six lines of text with how one knows it is done, and the IDs it depends on.
- An ID is an area word, a dash and a number never used before in that area.
- The pull request that finishes an item ticks it. Adding, removing or rewording an item needs the owner's OK.
- Cancelling and reopening a task are part of 0.2.0-alpha.3, because a failed task holds up everything that waits for it. Before that release come a 12-hour load run, three days without a restart and a run with a much bigger board.
- What the sources call proposed or not decided is called that in the file. A step with undecided content is one "Decide" item.
- Claiming the next ready task depends on the shared server, as [ADR 0041](0041-graph-layer-proposal.md) puts the graph layer after cross-device sync.
- Ready-made Windows programs, which [ADR 0061](0061-windows.md) left out, are an item. The pull request that builds them adds an `Edit (date)` line to that ADR.
- Importing a plan is merged after 0.2.0-alpha.3. The release carries programs for Linux x86-64 first, and none for Mac until the owner decides on signing.
- Milestones from 0.5.0 on stay in the roadmap.

## Rejected
- Importing `docs/PROGRESS.md`: its rows are features, not steps.
- Keeping the steps in `docs/roadmap.md`: it keeps the order and the reasons, and a fixed format does not fit its tables.
- One plan file per release, as before: an import would have to know which file is current.

## Consequences
- The file and the roadmap can drift apart; the pull request that changes one has to check the other.
- Revisit: if the import command needs more than ID, title, text, done and dependencies; the format and the file are changed together, and no released program or stored data depends on either yet.
