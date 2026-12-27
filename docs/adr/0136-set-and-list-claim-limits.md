# 136. Set and list the claim limits of repos over the wire and the command line

Status: proposed, 2026-12-26.

## Context

[ADR 0066](0066-a-repo-can-limit-its-claims.md) gives a repo a limit on its claims, but only a Rust program can set or read one.

## Decision

The requests, the two commands, their output and the hint about a name are as the Edit paragraphs of 2026-12-26 in [ADR 0066](0066-a-repo-can-limit-its-claims.md) say. In addition:

- `set-repo-limit` asks for the list before it sets the limit, so that it can tell a new name from a known one.
- It reports success only for `{"ok": true}`. If the connection breaks or the reply is not that, it says that the limit may be set all the same.
- `backup` and `restore` add the number of repo limits to what they say, only when there are any.

## Rejected

ADR 0066 lists the rejected shapes of the requests and commands. For the points above, the author's own alternatives:

- Asking for the list after setting: a new name would be on it and could not be told from a known one.
- Taking any reply without an error as success: another program on the port could be reported as a set limit.
- Saying `0 repo limits` for a board without any: it adds words to every backup of a board that uses no limits.

## Consequences

- Each `set-repo-limit` sends two requests.
- Scripts can rely on the lines of `list-repos` once released, so their shape is costly to change.

Revisit: a `set_repo_limit` reply that says whether the repo was known would replace the request for the list; it is a new field in the reply, added in `server.rs` and read in `repos.rs`.
