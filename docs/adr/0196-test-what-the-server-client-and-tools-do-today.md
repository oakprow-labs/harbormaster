# 196. Test what the server, client and tools do today

Status: accepted, 2027-01-02.

## Context

Some behaviour of the server, the client library and the MCP server had no test that would notice it changing. Two test helpers could lose their port to another test.

## Decision

Add tests for that behaviour as it is now, with no change to the code. The closed-log test uses a port below the system's range, and the MCP protocol tests keep their listener until they end.

## Rejected

- Adding these tests together with later changes to the same requests: a later change of an answer would then not show against a test of the old one. (The author's own alternative.)
- For the closed-log test, binding a free port and letting it go: another test or a program being started could hold or take it.

## Consequences

- A change to any of these behaviours now fails a test.
- Revisit: if the port below the system's range is busy on a test machine often enough to fail all five attempts; change how `start_unheard` picks it. Cheap to reverse.
