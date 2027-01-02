# 222. Commands that the pages show are pinned in the tests and run

Status: accepted, 2027-01-02.

## Context

docs/ONE-MACHINE.md, docs/RUNBOOK.md (sections 4 and 5) and docs/USAGE.md ("Talk to it", "MCP server") show commands, requests and messages that a user relies on. Tests of the behaviour behind them did not notice when a page and the programs drifted apart.

## Decision

- Shell blocks and request lines from ONE-MACHINE.md and RUNBOOK.md are copied into the tests. The test checks that the page still holds them word for word and runs only the copy, as docs/adr/0219-restore-lines-are-pinned-and-run.md does.
- `systemctl` is a shell function in the test that records each call and, on `stop`, ends the test's server.
- The messages of the restore refusal table are pinned as a list and each is provoked.
- The JSON lines of "Talk to it" are read from the page and sent to a server in the test process, as they are requests to a throwaway board and no shell commands.
- The test of `harbormaster-mcp` also holds that an argument wins over `HARBORMASTER_ADDR`.

## Rejected

- Running whatever the page's block holds, picked by one of its lines: a changed page would run commands that nobody reviewed for the test (author's own).
- Executable stand-ins for `systemctl` on `PATH`: a shell function needs no file (author's own).
- Repeating the refusals and claim fencing that older tests already hold, except where a case was not held: a claim without a lease at an old version, and the script reading counts that name a repo limit (author's own).

## Consequences

- An edit of a pinned block, line or message needs the same edit in the test.
- The ONE-MACHINE.md tests run on Linux only, as the page does.
- Revisit: if the pages change so often that the copies are a burden; move the blocks to script files that both the page and the tests take them from.
- Revisit: if `HARBORMASTER_ADDR` should win over an argument; change crates/mcp/src/main.rs, the test and docs/USAGE.md together.
