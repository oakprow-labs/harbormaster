# 0055. The MCP server starts without a server, and its calls have time limits

Status: proposed, 2026-12-22. Updates ADR 0022 and 0038.

## Context
`harbormaster-mcp` connected before it read its first line, so with the server down it exited and the session had no harbormaster tools until someone restarted it. No call had a time limit either: a link that froze without closing blocked the tool call for good.

## Decision
- The binary connects on the first tool call, not at start (`McpServer::connect_lazy`). `initialize` and `tools/list` never touch the network.
- `CONNECT_LIMIT` is 5 seconds and `CALL_LIMIT` is 30. The second covers the whole tool call, so a `task_claim`, which sends up to three requests, has 30 seconds in all.
- A call past its limit fails, and its connection is closed. The next call opens a new one, so a late reply is never read as the answer to another request (ADR 0034).
- For a tool that writes, the error says that the write may have gone through and to check the board first. Nothing is retried (ADR 0038).
- A claim that timed out is not handed out again. A new `task_claim` by the same owner is told who holds the task and until when: sessions may share a name, so the name does not prove whose claim it is.

## Rejected
- Trying to connect at start and carrying on if it fails. An address that never answers would hold up the tool list for 5 seconds, and the first call must be able to connect anyway.
- A limit on each request. One `task_claim` could then take 90 seconds.
- Limits inside `harbormaster-client`. Its callers can already put their own around a call (ADR 0034), and a default would change how existing ones behave.
- Settings for the limits. Nobody has needed one yet.

## Consequences
- A wrong address no longer stops the program at start; the first tool call reports it. An address that does not parse still does.
- A `task_claim` that went through unanswered keeps the task until its lease ends.
- Requests are answered one at a time, so a `ping` sent during a frozen call waits up to 35 seconds.
- Revisit: if real calls take longer than 30 seconds, raise the constant or make it a setting.

Edit (2026-12-29): a cut connection, an I/O error, a malformed reply and an over-limit reply get the same advice as a timeout. Read-only tools say they are safe to repeat; writes say the write may have gone through and to check the board first; a failed `task_claim` also warns not to work on a claim whose `version` was never received. When a tool that writes fails on a read, before its write or after the server said it wrote nothing, the error says that nothing was changed; a timeout there still gives the advice for a write.

Edit (2026-12-31): `harbormaster-client` has limits of its own now, off unless the caller sets them ([ADR 0214](0214-client-time-limits.md)). `harbormaster-mcp` keeps its own, because one tool call can send several requests.
