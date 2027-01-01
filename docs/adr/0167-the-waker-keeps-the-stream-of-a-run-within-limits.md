# 167. The waker keeps the stream of a run, within limits

Status: proposed, 2026-12-30. Adds to [ADR 0156](0156-a-run-is-watched-limited-and-ended-whole.md).

## Context

- Programs that read what an agent did need its output line by line, apart from its errors. `claude -p --output-format stream-json --verbose` prints [one JSON message per line](https://code.claude.com/docs/en/agent-sdk/typescript).
- ADR 0156 puts both outputs of a run into one file for each session, with the first 1 MiB of the last run.
- A failed write of the state ends all agents, so new files must not fill that disk or be able to fail that way.

## Decision

- **Keys.** `stream = claude` in a session's part and `streams = /whole/path` at the top. `streams` is required if any session has `stream`. If it is the state folder or lies in it, by real names, `run` and `run --dry-run` refuse. A person makes the folder, one for each waker.
- **A folder for each run**, `streams/<session's file name>-<start in Unix seconds>`, mode 0700, with `about.json` and `stream.jsonl`, mode 0600.
- **The changed output rule.** For a session with `stream`, standard output goes to `stream.jsonl`, at most 32 MiB, with no added text. Standard error goes to the output log under the rules of ADR 0156. Both are read to the end after a limit or a failed write. A session without `stream` is as ADR 0156 says.
- **The word to begin** comes through a socket pair instead of a pipe. The shell text is then `read -r word && [ "$word" = go ] && exec "$@" 3<&0 <&2 2>&3 3<&-`, so the locked file is still the input and the socket takes the errors. A waker that dies before the word still starts nobody.
- **A stream never stops a run.** Any error with its folder or files gives a run without a stream and one line in the log, never a state error. A write that fails during the run is recorded at once and gives one line when the run is over, also if the end of the output is never seen.
- **Limits.** 256 MiB and 100 folders. Before a start, the folders of runs that are over are removed, oldest first, until one more run of 32 MiB fits. A run is over if the state does not count it as running. A running one counts as 32 MiB. If none fits, the run has no stream.
- **Removal** takes only folders named like run folders, deletes only the plain files `about.json`, `stream.jsonl` and `end.json`, and then the folder if it is empty. Links and other names are not followed or counted.

## Rejected

- The stream in the state folder: it could fill the disk that the state needs.
- A third pipe for the errors: a program can be given only three open files without `unsafe`.
- Errors to nowhere, or straight to a file: the first loses why a start failed, the second has no size limit.
- A number of folders for each session: it misses sessions taken out of the config and gives no total limit.
- Counting a running run at its present size: eight or more could then grow past the total.
- Making the `streams` folder: on a disk that is not mounted it would be made in the wrong place.

The alternatives are the author's own or come from the design's own review; no public source gives them.

## Consequences

- At most eight runs keep a stream at once.
- The room for a new run is the 32 MiB of its stream, so the small `about.json` files can take the total a little past 256 MiB.
- Two wakers that share one `streams` folder do not know each other's runs, and one can remove the other's running stream.
- The stream is not masked, and stays until newer runs push it out.
- In a session with `stream`, a script that opens `/dev/stderr` by its path fails.
- The writes are made by the waker's one thread, so a `streams` disk that hangs would hold up the waker.
- Between the look at a file and its removal, something of the same user could put a link in its place.
- `check` does not look at the `streams` folder.
- Tried on Linux only.

Revisit: if the trial shows that 32 MiB or 256 MiB is wrong; the constants are in `crates/waker/src/streams.rs`, and cheap to change. The key names are not, once configs use them.
