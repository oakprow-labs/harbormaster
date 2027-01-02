# 0086. Null for an optional argument, and an argument that a client adds

Status: proposed, 2026-12-24. Changes [ADR 0080](0080-briefs-names-and-filters-in-the-mcp-tools.md).

## Context
harbormaster is meant for any MCP client. Two correct calls were refused:

- **`"ttl_seconds": null` in `task_claim`.** A model that fills in every argument sends null for what it has no value for. `ttl_seconds` was the only optional argument of our tools that refused it; the others take null as left out.
- **`wait_for_previous`.** `note_add`, `task_create`, `task_list` and `task_notes` refuse an argument they do not know, to catch a misspelled `brief`, filter or `about` (ADR 0080). Gemini CLI has an argument of its own that it sends to every server.

We read how in the source of Gemini CLI 0.74.1 (Apache-2.0), the newest release on 2026-12-24:

- It [adds the boolean `wait_for_previous`](https://github.com/google-gemini/gemini-cli/blob/v0.74.1/packages/core/src/tools/tools.ts#L545-L575) to every tool that it shows its model, and [tells the model](https://github.com/google-gemini/gemini-cli/blob/v0.74.1/packages/core/src/prompts/snippets.ts#L426) that it must be true for a call that needs the result of an earlier one. Left out, it means false.
- It [sends the arguments on](https://github.com/google-gemini/gemini-cli/blob/v0.74.1/packages/core/src/tools/mcp-tool.ts#L414-L444) to the MCP server [as the model gave them](https://github.com/google-gemini/gemini-cli/blob/v0.74.1/packages/core/src/tools/mcp-client.ts#L1594-L1620). We found nothing that takes `wait_for_previous` out.
- It [checks them against the tool's schema](https://github.com/google-gemini/gemini-cli/blob/v0.74.1/packages/core/src/tools/tools.ts#L707-L719) first, so what arrives is true or false.

## Decision
- **Null for `ttl_seconds` is the same as leaving it out.** `task_claim` then uses 900 seconds, and its reply shows that. In `task_renew` the argument is required, so null is still an error; it now says that the argument is required. An empty string, a fraction, a negative number and a number in quotes are errors as before.
- **The four tools ignore `wait_for_previous`,** whatever its value. It is about the order in which that program runs its own calls. Any other unknown argument is refused as before, also in the same call. The other eight tools ignore unknown arguments anyway.
- **The tool list stays as it is.** It does not mention `wait_for_previous`, and it does not say that null is allowed; it never did for the other optional arguments.

## Rejected
Nobody proposed these to us; they are the ones we thought of.

- Ignoring every unknown argument: a misspelled `brief` would be lost again.
- Letting `wait_for_previous` through only from Gemini CLI, by the name that a client gives itself: the specification says that a server [should not change what it does](https://modelcontextprotocol.io/specification/2026-07-28/basic#_meta) because of that name.
- Taking only true and false for it: the program checks that itself, and we have no use for the value.
- Naming it in the tool list or in the error about an unknown argument: every other program's model would read about an argument that does nothing.
- `"type": ["integer", "null"]` in the tool list: more text for every model, and a client that cannot read a list of types might fail on it. We did not look for one.

## Consequences
- None of our tools can ever have an argument of its own called `wait_for_previous`.
- Nobody has run Gemini CLI with harbormaster, and [CLIENTS.md](../CLIENTS.md) has no set-up for it. Since June 18, 2026 it is only for business licences and paid keys ([its page](https://github.com/google-gemini/gemini-cli/blob/v0.74.1/README.md)).
- A client that checks a call against the tool list may still refuse null by itself, before it gets here.
- We looked for such an argument in Gemini CLI only. Another program may add one too; its calls to the four tools would fail with an error that names it.

Tests: `crates/mcp/tests/spec.rs`. Every optional argument is sent as null and compared with leaving it out; which ones are optional is read from the server's own list. All twelve tools are called with `wait_for_previous`, and names close to it are still refused. Two more tests replay one client each, from its opening to its first tool call, with the messages that the specification shows: on [2024-11-05](https://modelcontextprotocol.io/specification/2024-11-05/basic/lifecycle), the oldest version we answer, and on [2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning), the newest. Those two passed before this change.

Revisit: if another program is found to add an argument of its own, add its name beside this one, in one place in `crates/mcp/src/lib.rs`. Taking a name out again would break the calls of the program that sends it.

Edit (2026-12-26): with `task_assign` ([ADR 0135](0135-task-assign-tool-for-agents.md)) there are thirteen tools. It also refuses an argument it does not know and lets `wait_for_previous` through, and the tests in `crates/mcp/tests/spec.rs` call it with the other twelve. Its `assignee` is required, and null there means anyone.

Edit (2027-01-01): every tool now refuses an argument it does not have, so "The other eight tools ignore unknown arguments anyway" no longer holds. All of them let `wait_for_previous` through, and a new argument of some other program would make its calls to any tool fail, not only to those named above.
