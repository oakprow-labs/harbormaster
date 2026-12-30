# 172. What convert does with its files and with MCP names

Status: proposed, 2026-12-30.

## Context

[ADR 0170](0170-the-writer-translates-a-saved-claude-code-stream.md) decides how a saved stream is translated. The command and the subagent part bring a few choices it does not cover.

## Decision

- STREAM has to be a plain file. A pipe or a folder is refused before it is opened.
- The command exits with code 0 once the log is written, and with 2 on wrong usage or failure.
- The name of an MCP tool is masked part by part as well as whole, so that the action name is masked like its canonical parts.

## Rejected

These are the author's own.

- Reading the stream from a pipe: the file is read twice, for the first time in it and for its events.
- Masking only the whole name `mcp__server__tool`: a secret is known only at the start of a word, so one after `__` was kept.

## Consequences

- If the program is killed, the part of the log stays, and the next run is refused until it is removed.
  Revisit: runs get killed in practice; write under another name and give the log its name at the end, in `crates/atif-writer/src/lib.rs`. Cheap to change.
- A secret that follows `_` in any other name or text is still not found.
  Revisit: such secrets show up in real logs; change where a word starts in `crates/atif/src/mask.rs`.
- Output piped from a running agent has to be saved to a file first.
  Revisit: a caller needs a pipe; keep a copy of the stream while reading it in `crates/atif-writer/src/lib.rs`. Cheap to change.
