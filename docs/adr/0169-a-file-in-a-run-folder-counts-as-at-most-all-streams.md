# 169. A file in a run folder counts as at most all streams together

Status: accepted, 2026-12-30.

## Context

The waker adds up the sizes of the files in the run folders (ADR 0167). Sparse files can report about 8 EiB each, so the sum can overflow.

## Decision

- Each file counts as at most 256 MiB, the limit for all streams. A folder with such a file is still over the limit, and no sum can overflow.
- `end.json` is written only into a real folder. A link or a file in its place gets nothing, and nothing is logged.

## Rejected

- Saturating adds: once the total is at its maximum, subtracting a removed folder gives a total that is too small, and a run gets a stream although a folder that stays is over the limit.
- A 128-bit total: it works too, but sizes above the limit carry no information the waker uses.

## Consequences

- The check for a real folder is made before the write, so a folder swapped for a link between the two is still followed.
- Revisit: the real size is needed, for example to report it; keep it in a wider type in `streams.rs`. Cheap to change.
