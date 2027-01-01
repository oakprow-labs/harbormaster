# 204. The dashboard and the waker send the token too

Status: proposed, 2027-01-01. Builds on [ADR 0201](0201-a-client-reads-its-token-from-a-file.md) and [ADR 0203](0203-the-commands-send-the-token-too.md). The owner has not accepted it yet.

## Context

A server with a list of tokens refused `harbormaster-dashboard` and `harbormaster-waker`, which sent none. The agents that the waker starts run as the same user and inherit its environment.

## Decision

- The dashboard, and every command of the waker that connects, read the file that `HARBORMASTER_TOKEN_FILE` names and send the token as the first line of each new connection, also after a reconnect. The checks and messages are those of `harbormaster-mcp`. Without the variable nothing changes.
- Both are never published, so they take `token_file.rs` from `harbormaster-mcp` with `#[path]`, and the dashboard takes the waker's `token.rs` and `shown.rs`.
- An answer to the token is read under the same size limit as every later one.
- Everything a server sends that these programs show has the token replaced by `[the token]`: error text, the owner and state of the switch, ids in the waker's log, and all text on the dashboard's page. Every token sent since the program started is replaced, not only the one the file has now. What the waker logs of it is also escaped and cut to 100 characters.
- An id that holds the token is not handed to an agent, like an id with a control character. The log says which, with the token replaced.
- The dashboard's page says only that something is wrong with the token. If the connection is lost, the server is slow or the answer is too large while the token is shown, the page says that instead. The log says what, and does not repeat the same line until a read goes well. A failed read is kept as long as a good one, so viewers cannot make it try faster.
- The waker waits longer after each failed look, as for any server that fails, and says the same failure once.
- An agent gets `HARBORMASTER_TOKEN_FILE` with the whole path of the file, because its `harbormaster-mcp` reads the file itself and may start in another folder. It does not get the token: the waker puts it in no argument and no variable. Without the variable the waker sets none.
- The waker writes the switch as `harbormaster-waker`, a name that the server allows from every machine ([ADR 0200](0200-a-token-writes-only-under-its-machines-name.md)). The agents write under their machine's name.

## Rejected

- Taking the variable from the agent: its `harbormaster-mcp` would be refused, and each session's setup would have to name the file again. It would protect nothing, because the agent runs as the user who can read the file.
- Giving the agent the token in a variable: every program it starts would have it, and no program reads it there.
- A setting per session for whether the agent gets the path: the waker cannot tell which agent uses `harbormaster-mcp`, and a setting would be one more thing to get wrong.
- A token of its own for the waker: the list is one entry per machine, not per program.
- A copy of `token_file.rs` in each program, or a new crate for it: a copy can drift, and a crate is one more name for a few dozen lines.

## Consequences

- An agent that the waker starts can read the token, as can every program of that user.
- A `path` into another crate's directory stops working if one of these two crates is ever published.
- Only the whole token is found. A server that sends a part of it, or the token written another way, is not caught; one that got the token already has it.
- A task or note whose id holds the token starts nobody. With a very short token made by hand, ordinary ids could hold it.
- The dashboard's page still shows the board to anyone who can open it.
- A service needs the variable set for the dashboard or the waker. Handing the file over with systemd's `LoadCredential` has not been tried.

Revisit: if agents on one machine are to have different rights, the waker would give each session its own file, in `agent.rs`; that needs the server to tell them apart first.
