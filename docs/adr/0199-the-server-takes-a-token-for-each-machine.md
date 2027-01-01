# 199. The server takes a token for each machine

Status: proposed, 2026-12-31. Builds the server's side of step 1 of [ADR 0016](0016-authentication-proposal.md), for 0.3.0 ([ADR 0054](0054-release-order.md)). The owner has not accepted it yet.

## Context

Whoever can reach the server's port can read and change the whole board. Two machines are to share one server, over a private mesh ([ADR 0042](0042-mesh-bind-and-allowlist.md)) or an SSH tunnel.

## Decision

- `HARBORMASTER_TOKENS` is a list `machine=hash,...`, where the hash is the SHA-256 of the token in hexadecimal. A machine has one or two hashes, so that a token can be replaced without a gap. The server does not start on an empty or broken list, on a hash listed twice, or on a machine name that is empty, has a space, control character, `/`, `=` or `,`, or is `harbormaster`, `person` or `harbormaster-waker`. An error names an entry by its place alone.
- With a list, the first line of a connection is `{"op":"authenticate","token":"..."}`, answered `{"ok":true,"machine":"pc"}`. Anything else gets one fixed answer with the code `unauthorized`, and the connection closes. Until the token is shown the server reads at most 8 KiB, the newline included, and waits at most 5 seconds in all. What is still sent to a refused connection is thrown away for up to 1 more second, so that the answer is not lost.
- A token is compared by its hash, against every entry and every byte.
- A second `authenticate` on a connection is an ordinary error.
- Without a list, which only loopback permits, the server works as before and answers `authenticate` with `"machine":null`. At start it prints whether tokens are on. A mesh address needs a list, also through the library: `Access::with_tokens`.
- `harbormaster new-token <machine> <new-file>` writes 32 random bytes in hexadecimal to a new file and prints only the list entry. The file has mode 0600 from its creation, and an existing file is not overwritten.
- `sha2` and `getrandom` (both MIT OR Apache-2.0) become direct dependencies of `harbormaster`. Both were already in `Cargo.lock`.
- The names of the machines are not yet bound to what a connection may write.

## Rejected

- Signed tokens from a login service: one more service to run; left for 0.4.0 (ADR 0016).
- Tokens for a mesh address only, with no list on loopback: a tunnelled port could not be closed.
- Making the token by hand, with `openssl` and `sha256sum`: the token shows on the screen and in shell history, and the steps differ on Windows.
- Our own SHA-256 or a random number source read by hand: code to get wrong where a mistake is a security hole.
- Keeping the list in the database: it would be in every backup, and Turso and Postgres would each need it.
- Saying why a first line was refused: the parser's message repeats what was sent.

## Consequences

- A token does not expire. To remove one, edit the list and restart the server.
- A mesh server without a list no longer starts, also one of another program that uses the library.
- Until the client library and `harbormaster-mcp` send a token, no program of ours is served by a server with a list, `harbormaster backup` included.
- On Windows the new file has the rights of its folder, so keep it in a folder that only its user can read.
- The number of connections is still not limited. One without a token now ends after about 5 seconds.

Revisit: if tokens must expire or be removed without a restart; the change is in `Tokens` and in `greet` in `server.rs`. The request, its answer, the code, the variable name and the command are hard to change once published.

Edit (2027-01-01): the names of the machines are now bound to what a connection may write ([ADR 0200](0200-a-token-writes-only-under-its-machines-name.md)).

Edit (2027-01-01): the program now refuses a mesh address without a list, and any other address the server may not listen on, before it opens the database, so such a start neither makes nor upgrades one; `Server::bind_with` refuses the same by itself. A broken list was already refused before that. The empty token is never accepted: `Tokens::entry` refuses it, a list that holds its hash is broken, and the server matches it to no entry.
