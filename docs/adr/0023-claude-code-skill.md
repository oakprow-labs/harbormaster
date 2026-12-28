# 0023. Claude Code skill

Status: accepted, 2026-12-21. Part of 0.3.0 (roadmap), after the MCP server (ADR 0022).

## Context
The MCP tools say what each call does, but not when an agent should claim, renew or write a note. GP asked for a small skill for that ("maybe skill instead?", then MCP first and the skill second).

## Decision
One skill, `skills/harbormaster/SKILL.md`, in the Agent Skills layout Claude Code reads (`name` and `description` frontmatter, then Markdown). It names the tools by their MCP names (`mcp__harbormaster__task_claim` and so on), is under 60 lines so it costs little context when it loads, and tells agents to: search notes before starting, claim before working and never take a held task, renew a lease before it ends, create one task per piece of split work, and write `decision`, `handoff` and `observation` notes only for what would be lost with the session.
A test (`crates/mcp/tests/skill.rs`) keeps the skill in step with the server: valid frontmatter, a short description, every tool mentioned, no invented tool name, and the length cap.

Rejected: packaging it as a Claude Code plugin with its own manifest and marketplace entry (nothing to publish yet; the layout can be wrapped later without changing the skill); putting the guidance in the MCP server's `instructions` field (it would cost context in every harness on every connection, where a skill loads only when relevant); one skill per tool (more context for no gain).

Not checked: how well agents follow it. A skill's effect needs a trial with real agents; until then its row in `docs/PROGRESS.md` stays unchecked.

Revisit: if another harness wants the same text, the file is plain Markdown and can be copied or symlinked; a plugin manifest can wrap `skills/` later.

Edit (2026-12-24): the skill now gives the tools their plain names, such as `task_claim`, because other MCP clients show other prefixes ([ADR 0085](0085-plain-tool-names-in-the-skill.md)). It is no longer for Claude Code only.

Edit (2026-12-28, PR #PRNUM): how well agents follow the skill has now had a first trial: eight real Claude Code sessions, one run per scenario, one model. The decisions entry of that PR says what held, what did not and what changed in the skill. One run each gives no rates, and no other program was tried.
