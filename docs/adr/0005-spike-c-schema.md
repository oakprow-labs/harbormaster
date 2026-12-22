# 0005. Data model: the spike C schema

Status: accepted, 2026-12-20 (supersedes the provisional entry fields in ADR 0004). ADR 0052 (proposed) updates the claiming rule.

## Context
ADR 0004 used a guess (`id`, `body`, `claimed_by`). GP chose the schema from the spike that was tested hard before: two tables, `notes` and `tasks`.

## Decision
- `notes(id TEXT PK UUID, ts, author, kind, body)`, append-only; inserts use `ON CONFLICT (id) DO NOTHING` so repeats are no-ops.
- `tasks(id TEXT PK, title, state 'open'|'claimed', owner NULL until claimed, version starting at 0)`.
- Claiming is optimistic: `UPDATE ... SET owner=?, state='claimed', version=version+1 WHERE id=? AND version=?`; one row changed means the claim won.
- `ts` and `version` are `BIGINT` on Postgres and `INTEGER` on Turso. No indexes beyond the primary keys; note search is `LIKE '%word%'` on `body`.
- The Store trait follows: `migrate`, `insert_note`, `get_note`, `count_notes`, `search_notes`, `insert_task`, `claim_task`. Rejected: keeping the id/body/claimed_by guess; `claimed_by` and "oldest unclaimed" claiming (the new model claims a named task by version).

## Consequences
Extensions get their own ADR each: indexes, an `edges` table, vectors. Open question for a later ADR: literal versus raw `LIKE` keywords. The `claim`/`insert`/`search` API merged from #3 is replaced by this one.
