# 200. A token writes only under its machine's name

Status: proposed, 2027-01-01. Builds on [ADR 0199](0199-the-server-takes-a-token-for-each-machine.md) and changes [ADR 0080](0080-briefs-names-and-filters-in-the-mcp-tools.md). The owner has not accepted it yet.

## Context

With a token for each machine the server knows which machine is calling, but a caller could still write any name: hold a claim, make a task or write a note as another machine's session.

## Decision

On a server with a list of tokens, every `owner`, `created_by` and `author` in a request that writes must be the machine's name, such as `pc`, or start with `pc/`. Otherwise nothing is done and the answer has the code `wrong_machine`, with a text that says which name to use. The check comes before the store, so Turso and Postgres behave the same.

The names that our own commands write are taken from every machine, each only in its field:

| Name | Field | Written by |
|---|---|---|
| `harbormaster` | `created_by`, `author` of a note | the import of a plan |
| `harbormaster-waker` | `created_by` | the waker's switch |

None of them can hold a claim. `person` is the third such name: a person's rejection of a result writes it as the `author` of a failure report. The server has no request for failure reports yet, so it is refused everywhere until that request takes it there.

`assignee` and the search filters are not checked: they do not say who writes. A server without a list takes any name, as before.

Each request lists its fields in one place in `server.rs`, with none left out, so that a new request or field does not compile until it is decided whether it holds a name. A test also fails for a request that is not in its table.

## Rejected

- Leaving names to the clients, as in ADR 0080: a token would not stop one machine from finishing or releasing another's claim.
- Writing the machine's name in place of what was sent: a caller would hold a claim under a name it does not know.
- The three names allowed in every field: any machine could hold a claim that looks like one of our commands'.
- Our own commands writing `pc/harbormaster` and such: the programs look for these names as they are, and boards hold them already.

## Consequences

- A claim held under a name of no machine can no longer be renewed, finished or released, and ends when its time runs out. One from `0.1.0-alpha.1` never does, so end those first.
- Any machine can still write the three names, for example a rejection as `person` once that request exists.
- Requests that write no name, such as `cancel_task` and `assign_task`, are open to every machine.
- Machine names are now hard to change.

Revisit: if the three names must be bound to one machine; the change is in `Name::check` in `tokens.rs`. The code `wrong_machine` is hard to change once published.

Edit (2027-01-01): `insert_task` writes no name at all, so any machine can still make a task with no creator recorded. The import of a plan, named in the table above, is a command still to come.
