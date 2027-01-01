# 137. Ask about the spelling when a new task's repo looks new beside others

Status: proposed, 2026-12-26.

## Context

`web` and `Web` are two repos. `set-repo-limit` asks about a name that looks wrong, but a task made under a misspelled repo passed without a word, and the limit of the real repo did not count for it.

## Decision

The rule, the reply, the client library, the MCP tool and their limits are as the Edit paragraphs about the hint of a new task in [ADR 0066](0066-a-repo-can-limit-its-claims.md) say. In addition:

- `crewlog` gives only a fact, `Created::new_repo`. The server writes the sentence.
- The words are in `crates/harbormaster/src/hint.rs`, which the library and the program each compile for themselves. It is no part of the public API.
- The reply field is called `hint`.

## Rejected

ADR 0066 lists the rejected shapes of the reply. For the points above, the author's own alternatives:

- The sentence or the list of names from `crewlog`: the library would carry wording for people, and every create would have to read the list.
- A public function for the words: one more name to keep stable.
- A second copy of the words in the server: the command and the server could drift apart.
- A reply field called `warning`: most first tasks of a new repo are right, so it is a question.

## Consequences

- `hint`, `Created::hint` and `Created::new_repo` are costly to rename after a release.
- The wording can change at any time; a program must not read the names out of it.

Revisit: a program that needs the names, or a tool that lists the repos for agents. A list field beside `hint` in the reply would be added in `server.rs` and `crates/client/src/lib.rs`, and breaks nobody.
