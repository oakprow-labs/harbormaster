# 201. A client reads its token from a file

Status: proposed, 2027-01-01. Builds on [ADR 0199](0199-the-server-takes-a-token-for-each-machine.md). The owner has not accepted it yet.

## Context

A server with a list of tokens serves no client that does not send one. Agents' configuration files, such as `.mcp.json`, are often shared or committed, so a token does not belong in them.

## Decision

- `harbormaster_client::Client::authenticate(token)` sends the token and returns the machine's name, or `None` from a server without a list. `connect` is as before. After the answer `unauthorized` the client is not usable, because the server has closed the connection.
- `harbormaster-mcp` takes the path of the token's file from `HARBORMASTER_TOKEN_FILE` (in Rust, `McpServer::with_token_file`). It reads the file for each new connection, so a replaced token is used from the next one on.
- The file is at most 4096 bytes, and spaces and line ends around the token are dropped. On Unix a file with any right for group or others is refused. On Windows the rights are not checked, and the file has those of its folder.
- A missing, empty or too open file fails the tool call before a connection is opened. No message has the token or the path in it: someone may set the variable to the token itself.
- A server that does not know `authenticate` gets no further request, and the message says to upgrade it or unset the variable.
- Sending the token is within the 30 seconds of the tool call.

## Rejected

- The token in a variable or in `.mcp.json`: it would be copied with the configuration.
- A `connect` that takes the token: a second way to connect, and a program that has a connection already could not use it.
- Going on without a token when the server is too old: the user asked for tokens, and that server serves anyone.
- Reading the file once, at start: a replaced token would need a restart of every agent's session.
- Checking the access list on Windows: the standard library cannot read it, and a new dependency or `unsafe` code would be needed.

## Consequences

- Every program that runs as the file's user can read the token.
- The other commands, the dashboard and the waker send no token yet. Reading the file is private to `harbormaster-mcp` until they need it.
- On Unix a file that systemd hands to a service may show a group right and be refused. Nobody has tried it.

Revisit: if systemd's files are refused, or a second program reads the file; the change is in `token.rs` of `harbormaster-mcp`. The variable name and `authenticate` are hard to change once published.

Edit (2027-01-01): a file that starts with a UTF-8 byte order mark is refused with a message that says so, because the mark would be sent as part of the token. A program on the server's port can answer with an error that repeats the token, so `harbormaster-mcp` replaces the token in the text of every failed tool call before it shows it.

Edit (2027-01-01): `backup`, `set-repo-limit` and `list-repos` send the token too ([ADR 0203](0203-the-commands-send-the-token-too.md)). The reading of the file is now in `token_file.rs`, of which `harbormaster` has a copy.

Edit (2027-01-01): the dashboard and the waker send the token too ([ADR 0204](0204-the-dashboard-and-the-waker-send-the-token-too.md)).
