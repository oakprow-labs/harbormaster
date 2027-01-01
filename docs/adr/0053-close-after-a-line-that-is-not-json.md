# 0053. Close the connection after a line that is not JSON

Status: accepted, 2026-12-22. Changes one line of ADR 0008.

## Context
ADR 0008 keeps the connection usable after any bad line. So an HTTP request sent to the port gets an error for each header line, and then a valid operation in its body is run. A web page can make a browser on the same machine send such a request to a loopback port.

## Decision
- A non-empty line that is not JSON gets one error reply, then the server closes the connection. Nothing after that line is run.
- JSON that is not a valid request (unknown `op`, missing field, wrong type, not an object) still gets an error and keeps the connection open.
- An empty line keeps the connection open, as before. This is not the same hole: an HTTP request starts with its request line, which is not JSON.
- A line over 1 MiB keeps the connection open, as before (ADR 0013). This is not the same hole for HTTP: a very long request line is followed by header lines, which are not JSON and close the connection.
- Before closing, the server ends its side and reads and discards input for up to 1 second. Closing with unread input resets the connection, which can lose the error reply.

The client library and the MCP server only send JSON made by `serde_json`, one object per line, so neither is affected.

Rejected: closing after any bad request, since a client with one wrong field would lose its connection; detecting HTTP by its method names, since that covers only one protocol; closing after an empty or too long line too, not needed for this hole.

Limit: a peer that can send a first line over 1 MiB and then a JSON line, with no other line between, is still served. HTTP cannot.

Revisit: if another protocol can reach an operation through an empty or too long line, close after those too in `connection` in `crates/harbormaster/src/server.rs`.

Edit (2026-12-29): a line that is not UTF-8 closes the connection too: it gets one `bad request` error, and nothing after it is run. Before, the server replaced the bad bytes with U+FFFD and ran the request, so it could store text that the client never sent. A line over 1 MiB is still only too long, whatever bytes it has.
