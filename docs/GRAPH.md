# Graph layer (proposed)

Status: proposed, 2026-12-21. One piece is built, released in 0.2.0-alpha.3: a task can wait for other tasks ([ADR 0067](adr/0067-a-task-can-wait-for-other-tasks.md)). The rest is not started, and no code exists for it. Claim-next comes before the shared server, because it is useful on one machine too (decided 2027-01-02; `GRAPH-1` in [plan.md](plan.md)); it has no release and no date. Phases G2 to G5 are not scheduled and follow cross-device sync. Everything here is open to change; each phase gets its own ADR before code.

## Goal
Replace token-heavy chat between agents with shared, queryable structure: tasks that block each other, symbols and specs that other work depends on, and a small tool surface an agent can read cheaply. Several organisations and repositories may share one deployment, so isolation is part of the design, not an add-on. Example names below (`org_a`, `org_b`, `repo_1`) are placeholders.

## Principles
1. One authoritative store for claims and task state: the Postgres shared tier. Claims need one place that says who won. Per-session databases merged later cannot give safe claims, because two sessions can both believe they hold a task until the merge.
2. No separate graph database server. Graph queries are plain SQL, with recursive CTEs for traversal.
3. The existing `tasks` and `notes` tables stay. The graph adds tables beside them; tasks can be edge endpoints.
4. The MCP surface stays small: the existing tools are extended, not replaced by a second server.

## Data model
`nodes`

| Column | Notes |
|---|---|
| `id` | deterministic: `<org>/<repo>/<kind>/<name>`, for example `org_a/repo_1/struct/MeshBuffer`, so a merge or re-ingest is an idempotent upsert |
| `org_id`, `repo_id` | owner |
| `visibility` | `public`, `org` or `session` |
| `labels` | JSON array, for example `["Symbol","Struct"]` or `["Task"]` |
| `props` | JSON object: status, file path, line range, owner session |
| `embedding` | optional vector of a configurable dimension |
| `updated_at`, `version` | epoch milliseconds, and a counter for optimistic updates |

`edges`

| Column | Notes |
|---|---|
| `id` | deterministic, for example `<src>\|<rel_type>\|<dst>` |
| `src`, `dst` | node ids, cascading delete |
| `rel_type` | orchestration: `BLOCKS`, `SPAWNED`, `MODIFIED_BY`, `VERIFIED_IN`; structure: `CALLS`, `IMPORTS`, `TESTED_BY` |
| `org_id`, `repo_id`, `props`, `updated_at` | as for nodes |

Indexes on `(org_id, repo_id)`, `(src, rel_type)` and `(dst, rel_type)`, and a vector index where the backend has one.

## Isolation
Postgres row-level security, with the organisation set per transaction (`SET LOCAL app.current_org`). `public` nodes are readable by every organisation; `org` nodes only inside their organisation; `session` nodes never leave the machine that wrote them and are stripped before anything is promoted. Tests prove that organisation B cannot read organisation A's `org` nodes, by query, by traversal and by search.

## Claiming
`claim next unblocked task`: a task is unblocked when every incoming `BLOCKS` edge comes from a task that is `done`. The claim is one statement with `FOR UPDATE SKIP LOCKED`, and it reuses the existing leases (ADR 0019), so a crashed worker's task comes back after its ttl. A `BLOCKS` edge that would close a cycle is refused at insert time. A task finishes as `done` or `failed`, with result edges.

## Traversal and search
- Traversal: a recursive CTE that tracks the path to stop cycles, a maximum depth of 4 and a row cap.
- Search: top-k nearest vectors as anchors, then a bounded expansion around them. The embedding model is local and open, with a configurable dimension (a large hosted model is not assumed), and its licence is checked before use.

## MCP tools
Extend the current tools; keep schemas and answers terse.
- `graph_upsert`: nodes and edges in a batch.
- `graph_context`: from node ids or a query embedding, a compact neighbourhood (depth 1 to 3): callers, specs, blocking tasks.
- `task_claim`: next unblocked task (extends the current tool).
- `task_complete`: `done` or `failed`, plus result edges.

## Phases
| Phase | Scope |
|---|---|
| G1 | edges, `BLOCKS`, claim-next-unblocked, `done` and `failed`. Overlaps the task-listing and done-state work. Claim-next comes before the shared server. |
| G2 | nodes, visibility and row-level security |
| G3 | traversal and `graph_context` |
| G4 | embeddings and hybrid search |
| G5 | code-graph ingestion per repository (tree-sitter), as a separate job |

## Deferred or cut
- An openCypher compiler: a large surface for little gain over the four tools; revisit only if agents need ad-hoc queries.
- Per-session local stores merged later: unsafe for claims (principle 1).
- An in-memory graph library such as petgraph: only if a needed algorithm cannot be written in SQL.
- Turso as the graph backend, until the checks below pass.

## Things to verify before building
- Whether Turso supports `WITH RECURSIVE` and vectors on the pinned version. An earlier spike said no for recursive queries; the 0.9.0-pre.10 source now contains a recursive-CTE input and the functions `vector32` and `vector_distance_cos`. A column type spelled `F32_BLOB` is libSQL syntax and is not confirmed. Re-run the spike on the pinned version before relying on either.
- Licences, checked when each is first needed (found 2026-12-21): petgraph 0.8.3 is MIT or Apache-2.0; tree-sitter 0.27.3 is MIT; the pgvector Rust crate 0.4.2 is MIT or Apache-2.0; open-cypher 0.5.0 is Apache-2.0; decypher 0.6.1 is offered under EUPL-1.2, MIT or Apache-2.0 (take the MIT or Apache terms). The embedding model's licence is open.
