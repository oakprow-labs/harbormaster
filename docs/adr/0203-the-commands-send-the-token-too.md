# 203. The commands that connect send the token too

Status: proposed, 2027-01-01. Builds on [ADR 0201](0201-a-client-reads-its-token-from-a-file.md). The owner has not accepted it yet.

## Context

A server with a list of tokens refused `harbormaster backup`, `set-repo-limit` and `list-repos`, which sent none. The plan names only the server, the client library and `harbormaster-mcp` for tokens. Doing the commands in the same release is an extension of the plan that the owner has not accepted yet.

## Decision

- Every command that connects reads the file that `HARBORMASTER_TOKEN_FILE` names, with the checks and messages of `harbormaster-mcp`, and sends the token before its first request. Without the variable nothing changes.
- The commands connect through one function, which does this. A new command that uses it needs nothing more.
- The file is read before the connection is opened. If reading it or showing the token fails, no request is sent, and a backup leaves no file.
- A program on the server's port can send the token back. In errors and warnings it is replaced by `[the token]`, both as it is and as it is written between quotes, with escapes. What a command prints on success is not changed: `list-repos` prints a repo name as the server sends it, as `harbormaster-mcp` passes an answer on.
- The reading of the file and the messages are in `token_file.rs`, which `harbormaster` and `harbormaster-mcp` each have a copy of. A test fails if the two differ.

## Rejected

- One function for both programs, in `harbormaster-client` or in the library of `harbormaster`: a new public name in a published crate, which is hard to take back. `harbormaster` does not depend on `harbormaster-client` either.
- A link or a `#[path]` to the other crate's file: a published package holds only its own directory, and a symbolic link is not kept on every Windows checkout.
- A crate for the shared code: one more published name for a few dozen lines.
- The token as an argument of a command: other users can read the arguments of a process.
- Leaving the commands without tokens: the hourly backup would fail on every server that has tokens on.

## Consequences

- A change to `token_file.rs` is made in both copies.
- The machine that runs the server needs a token in a file that the user of the backup can read.
- The dashboard and the waker send no token yet.

Revisit: if a third program outside these two crates reads the file, or `harbormaster-client` gets a public way to read it; then the copies go and `token.rs` and `hello.rs` call it.

Edit (2027-01-01): the dashboard and the waker send the token too. They are not published, so they take `token_file.rs` of `harbormaster-mcp` with `#[path]`, and there are still two copies of it ([ADR 0204](0204-the-dashboard-and-the-waker-send-the-token-too.md)).
