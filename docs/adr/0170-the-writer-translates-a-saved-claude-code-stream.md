# 170. The writer translates a saved Claude Code stream

Status: proposed, 2026-12-30.

## Context

- `claude -p --output-format stream-json --verbose` prints one JSON message per line, with [documented types](https://code.claude.com/docs/en/agent-sdk/typescript).
- A short run of Claude Code 2.1.354 was compared with them. It showed: a tool result that worked can lack `is_error`; lines of subagents have `parent_tool_use_id` and `agent_id`; a subagent's tool result can lack `tool_use_result`; the `init` and `result` lines have no timestamp; some `system` subtypes, such as `task_summary` and `post_turn_summary`, are not in the documented types. It had no background command, denied call or MCP call.
- A log follows [ATIF 2](https://github.com/harbor-framework/atif), which marks cut, masked and omitted fields in `modified_fields`.

## Decision

- A new unpublished crate, `harbormaster-atif-writer`. Its program, `harbormaster-atif-writer convert claude STREAM LOG`, follows in a pull request of its own: LOG is new, mode 0600, and is removed again if the translation fails. The look for the first time in the stream, the run id from the file name and the judging of an unfinished last line come with it too.
- The translator is a state machine over lines, with no file or clock. Event ids come from byte positions.
- A background start (`backgroundTaskId`, `detachedToolCall`, status `async_launched` or `remote_launched`, or a `Monitor` task id) gets `task_detached` and no `errored`. Any other result gets `errored`, false if unmarked. No exit code.
- A run is failed if its last `result` message has `is_error: true` or a subtype that starts with `error`, and completed otherwise. The documented types allow an error subtype without the mark.
- Kept, masked then cut: shell commands (first 3 KiB, last 1 KiB), output of shell commands and of failed actions (1 and 3 KiB), the agent's text (1 and 1 KiB), the first 20 other arguments by name (100 and 100 bytes). Paths and names are kept in full up to 64 KiB. Names of arguments that become the same are numbered.
- Left out, with their size: other output, contents of writes and edits, any `prompt` argument, the `SendMessage` message and the `Workflow` script. Prompts given to the run, reasoning and system text are not read into the log.
- A value under a name that tells of a secret is masked even though the name is apart from it, at any depth of an argument.
- `final_metrics` sums the `usage` of all result messages, with cache tokens in the input. The last cost that is not zero goes in our own field.
- A message with a list of ids in `supersedes` is dropped whole and counted as replaced; an empty list counts as none. A `user` message marked `isReplay` is passed over.
- A line over 8 MiB or 500,000 JSON values, or that is no JSON object, is counted as unreadable. An unfinished last line that is no JSON counts as cut; a blank one counts as nothing.
- A line without its own time takes the time before it. Before the first time, it takes the first time in the stream; the file's date only if there is none. All such times are marked.
- The run id is the STREAM file's name without its ending. A stream without a result ends as `lost`.
- Lines of subagents are counted as `unknown`, and `task_notification` is passed over, until both are translated.

## Rejected

These are the author's own or come from the design's own review; no public source gives them.

- The file's date for every line before the first timestamp: the date is the end of the run, so no later time could be earlier than it, and all times would become that date.
- Treating a result without an error mark as unknown: it counts as completed.
- Judging a run by `is_error` alone, or counting every subtype other than `success` as failed: the first can call a run that hit a limit completed, the second would fail a result that lacks a subtype.
- Exit codes read from output text: the text would decide the outcome.
- Typed parsing of each message: one field of an unexpected type would lose the whole line.
- The analyzer's limit of 100,000 values for a stream line: a structured result of a large edit can pass it.
- Keeping the subagent's report as output: it is not output of a shell command or of a failed action.

## Consequences

- Hiding secrets cannot find all of them (ADR 0165). For example, a password that is the next item of a list after `--password`, or an `Authorization: Basic` header given as an argument, is kept.
- File text can still appear in a log: in shell commands (also a file written by one), in their output (also a file printed by one), in error messages such as that of a failed edit, in the agent's texts, and in the first and last 100 bytes of other tools' arguments.
- A message that replaces another is lost, while the replaced one stays. A later result of a tool call in it has no name, so its output is kept only if it failed.
  Revisit: replacing messages show up in real logs; translate them in `crates/atif-writer/src/claude.rs` and leave out what was already written.
- A line with a lone surrogate escape, which a program that cuts text inside a character can print, is refused by the parser and counted as unreadable, so that action has no outcome.
- A background call in a result without `tool_use_result` reads as finished. Subagent results can be such.
- A long MCP call that Claude Code moves to the background may read as finished.
- By the documentation a `Workflow` result with `status: async_launched` and an `error` never ran; it is still written as a background start that never ends.
- By the documentation `usage` leaves out subagents, so the token totals are of the main conversation, while the cost covers more.
- The size of a whole log is not limited here; a later part adds the limit.
- "First 20" arguments are by name order, not the order printed.
- A later version of Claude Code can add line types; they are counted, not translated.
  Revisit: `unknown` grows in real logs; add the type in `crates/atif-writer/src/claude.rs`.
- The limits of kept text are cheap to change, in `crates/atif-writer/src/keep_text.rs`. Logs already written keep what they hold.
  Revisit: a trial shows that too little or too much is kept.
