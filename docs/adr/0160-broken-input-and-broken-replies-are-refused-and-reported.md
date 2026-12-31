# 160. Broken input and broken replies are refused and reported plainly

Status: accepted, 2026-12-29.

## Context

A review of how the server, the client library, the MCP program and the dashboard treat odd input and failed connections found cases where bad input was accepted, a failure was reported as something else, or a caller was not told whether a write may have happened.

## Decision

- The server answers a request line that is not UTF-8 with one `bad request` error and closes the connection (Edit in ADR 0053).
- In the client library, a reply cut off inside a character is `Error::Closed`. A `lease_until` that is not a whole number from 0 up is `Error::Protocol`, and a refused lease has no time.
- The MCP program adds advice to every failed call without a usable answer (Edit in ADR 0055), takes a whole float such as `1.0` for an integer argument (Edit in ADR 0051), and limits its input lines to 1 MiB and survives a line that is not UTF-8 (Edit in ADR 0035).
- The dashboard refuses a lone carriage return in a request head at once, shows a negative version as `not known`, and shows when each task last changed (Edit in ADR 0079).
- A refusal shows a blocker's state the way it shows ids and names, and quotes an id or a name that has a blank character such as U+2800.

## Rejected

All of these are the author's own.

- Running a line with its bad bytes replaced. The server could store text the client never sent.
- Not running a last line that has no newline. A client that closes its side after the request is served today, and a cut JSON object does not parse.
- The `arbitrary_precision` feature of `serde_json` to read `1.0` as an integer. It changes the server's error texts when both programs are built together.
- A second error type in the MCP program for the advice.
- One shared line reader for the server and the MCP program. It would need new public API.

## Consequences

- A `lease_until` that cannot be read is an error even if the reply says the claim was granted, so the caller has no lease while the server may hold the claim.
- A line that is too long gets a reply with id null, so a client that waits for its id may wait for good.
- A timeout while `task_claim` reads the task, before it claims, still says that a write may have gone through.
- `harbormaster-mcp` shows ids with blank characters as they are. The list of blank characters is in `crates/crewlog/src/lib.rs`.

Revisit: if a client hits the line limit, raise `MAX_LINE_BYTES` in `crates/mcp/src/lib.rs`. If ids with blank characters turn up in the MCP texts, give `shown_id` there the same rule; it is cheap. If the line readers drift apart, move one into a shared crate, which adds public API.
