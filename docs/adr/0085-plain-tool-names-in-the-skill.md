# 0085. Plain tool names in the skill

Status: proposed, 2026-12-24. Changes [ADR 0023](0023-claude-code-skill.md).

## Context
harbormaster is meant for any MCP client. The skill spelled every tool as Claude Code shows it, `mcp__harbormaster__task_claim`. The server only offers `task_claim`; each program makes its own name from that. We read how, on 2026-12-24:

| What the model sees | Program and version | Read in |
|---|---|---|
| `mcp__harbormaster__task_claim` | Claude Code | [permissions](https://code.claude.com/docs/en/permissions) (names no version) |
| | Pi 1.11.0 | [MCP servers](https://github.com/earendil-works/pi/blob/v1.11.0/packages/coding-agent/docs/mcp.md) |
| | Qwen Code 0.31.1 | [source](https://github.com/QwenLM/qwen-code/blob/v0.31.1/packages/core/src/tools/mcp-tool.ts) |
| `harbormaster_task_claim` | OpenCode 2.6.7 | [MCP servers](https://github.com/anomalyco/opencode/blob/v2.6.7/services/site/src/docs/content/mcp-servers.mdx) |
| | Kilo Code 7.11.3 | [MCP](https://github.com/Kilo-Org/kilocode/blob/v7.11.3/packages/kilo-docs/pages/automate/mcp/using-in-kilo-code.md) |
| `harbormaster__task_claim` | Goose 1.64.0 | [Code Mode](https://github.com/aaif-goose/goose/blob/v1.64.0/documentation/docs/guides/managing-tools/code-mode.md) |
| | Cline 4.1.30 (its command line: 3.0.77) | [source](https://github.com/cline/cline/blob/v4.1.30/sdk/packages/core/src/extensions/mcp/name-transform.ts) |
| `task_claim`, in a group named after the server | Codex CLI 0.180.0 | [source](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/codex-mcp/src/tools.rs) |

All of them but Claude Code read skills from `.agents/skills/` and project instructions from `AGENTS.md`. We read that in:

| Program | Skills | Instructions |
|---|---|---|
| OpenCode | [skills](https://github.com/anomalyco/opencode/blob/v2.6.7/services/site/src/docs/content/skills.mdx) | [instructions](https://github.com/anomalyco/opencode/blob/v2.6.7/services/site/src/docs/content/instructions.mdx) |
| Codex CLI | [skills](https://learn.chatgpt.com/docs/build-skills) | [AGENTS.md](https://learn.chatgpt.com/docs/agent-configuration/agents-md) |
| Pi | [skills](https://github.com/earendil-works/pi/blob/v1.11.0/packages/coding-agent/docs/skills.md) | [configuration](https://github.com/earendil-works/pi/blob/v1.11.0/packages/coding-agent/docs/configuration.md) |
| Goose | [skills](https://github.com/aaif-goose/goose/blob/v1.64.0/documentation/docs/guides/context-engineering/using-skills.md) | [hints](https://github.com/aaif-goose/goose/blob/v1.64.0/documentation/docs/guides/context-engineering/using-goosehints.md) |
| Qwen Code | [skills](https://github.com/QwenLM/qwen-code/blob/v0.31.1/docs/users/features/skills.md) | [memory](https://github.com/QwenLM/qwen-code/blob/v0.31.1/docs/users/features/memory.md) |
| Cline | [source](https://github.com/cline/cline/blob/v4.1.30/sdk/packages/shared/src/storage/paths.ts); its page on skills does not say it | [rules](https://github.com/cline/cline/blob/v4.1.30/docs/customization/cline-rules.mdx) |
| Kilo Code | [skills](https://github.com/Kilo-Org/kilocode/blob/v7.11.3/packages/kilo-docs/pages/customize/skills.md) | [agents.md](https://github.com/Kilo-Org/kilocode/blob/v7.11.3/packages/kilo-docs/pages/customize/agents-md.md) |

Claude Code reads [`.claude/skills/`](https://code.claude.com/docs/en/skills) and [`CLAUDE.md`](https://code.claude.com/docs/en/memory). It reads `AGENTS.md` only where there is no `CLAUDE.md`.

## Decision
- **The skill uses the plain names.** One sentence near its top says that most programs add a prefix, shows two of the forms, and says to use the names that the program shows.
- **One file for all programs.** It is copied to `.claude/skills/harbormaster/` for Claude Code and to `.agents/skills/harbormaster/` for the others.
- **[CLIENTS.md](../CLIENTS.md) has a set-up for each program**, and a few lines to paste into `AGENTS.md` or `CLAUDE.md` for a session that does not open the skill. It says that only Claude Code has been tried.

## Rejected
- Keeping Claude Code's names: five of the eight programs show others, so the skill would name tools that are not in the model's list.
- A copy of the skill for each program, or a script that fills in the prefix: more files to keep in step, for a difference that one sentence explains.
- A placeholder such as `<prefix>task_claim`: longer, and the model has to work out the name all the same.
- `trust` in Qwen Code's set-up: in its default mode a model still reviews every call to a trusted server, even one that an allow rule covers. CLIENTS.md gives the allow rule alone.
- The same guidance in the MCP server's `instructions`: ADR 0023 left it out because it costs context on every connection. That can be decided again on its own.

## Consequences
- In Claude Code the model now has to match `task_claim` to `mcp__harbormaster__task_claim`. No agent has worked with the new text yet, in any program.
- A skill copied earlier keeps working in Claude Code. The new one needs no newer `harbormaster-mcp`: the tools are the same.
- The skill has 41 lines and 4,425 bytes (before: 39 lines and 4,507 bytes).
- The programs change often, so a name or a setting may be out of date soon. The links point at the versions we read, except those to the pages of Claude Code and Codex, which name none.

Tests: `crates/mcp/tests/skill.rs`. Those that asked for Claude Code's names now ask for the plain ones. A plain name has no prefix to find it by, so the check for invented names now looks at every word with an underscore and every word alone in backticks, in the skill and in the lines for `AGENTS.md`. It compares them with the server's own list of tools and arguments. A name that does have a prefix must be one of the tools. New tests check that the prefix is explained once, and that the examples and the lines in CLIENTS.md fit our tools. Nothing parses the TOML and YAML examples, so their lines are compared as text.

Revisit: after a run with a second program, or if agents in Claude Code fail to find a tool by its plain name. Going back changes only text.
