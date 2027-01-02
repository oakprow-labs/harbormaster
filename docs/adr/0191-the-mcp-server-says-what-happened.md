# 191. The MCP server says what happened, and looks before it sends

Status: accepted, 2027-01-01. Adds to ADR 0038, and reverses one choice of ADR 0080.

## Context
In trials, agents repeated work or gave up. The first call after a server restart failed as if a write might have happened. A misspelled argument was ignored. A lost claim gave three possible reasons at once. A holder did not learn of notes added after its claim.

## Decision
- Before sending on a kept connection, the MCP server asks `Client::is_closed_by_server()` and connects again if true. The client peeks without waiting and takes no byte. A request once sent is never sent again.
- Every tool refuses an argument it does not have and names those it takes. ADR 0080 had rejected this for all tools, as it could break calls that work; the trials showed that a silent wrong argument costs more. `wait_for_previous` is still let through (ADR 0086).
- After the server refuses a write for lack of a live claim, the MCP server reads the task once to give the reason. If it cannot, the old words stand.
- The server's refusal of a lease length is reworded in the MCP server to name `ttl_seconds`.
- `task_renew` and `task_done` count the task's notes with `list_notes` after the write. The count is null if it cannot be had in 5 seconds.

## Rejected
- Retrying a failed write once: it may have been applied (ADR 0034, ADR 0038).
- Making `is_usable()` false for a closed connection: it changes what an existing method answers.
- A probe request before each write: a round trip on every call, and it sees no more than the peek.
- A second write to learn why a claim was refused: a refusal must change nothing.
- Changing the server's error text: older servers would keep the old one.
- Adding the note count to the server's replies: a protocol change for what an existing request gives.

## Consequences
- A server that closes just after the check still gives "the write may have gone through".
- A refused claim write, a renewal and a `task_done` cost one more read.
- A connection wrapped with `McpServer::new` cannot be reopened, as before.
- Revisit: if the extra read for notes proves costly; add the count to the replies of `renew_lease` and `finish_task` in the server.
