# 149. A trademark note that fits both licences

Status: accepted, 2026-12-27.

## Context

rcad-kernel has a `TRADEMARKS.md` that says the Oakprow and Tiphys Labs names and logos are not licensed with the code. harbormaster had none. rcad-kernel's text names one licence, the AGPL; harbormaster has two.

## Decision

- harbormaster gets the same note, at the root. Its licence paragraph names both licences and says that neither licenses the names and logos.
- The note names Oakprow and Tiphys Labs. Whether it also covers the name "Harbormaster" is asked in the pull request.
- The README footer links it. `NOTICE` and its copies in the crates stay as they are.

## Rejected

- Copying rcad-kernel's text unchanged: it would say that the whole repository is under the AGPL, which is wrong for `crates/client`.
- One note in the client crate as well: the names are the same, and a second copy can drift (the author's own).
- A trademark line in `NOTICE`, as rcad-kernel has: the file is copied into every crate, so it would change all of them for a line that this note already has (the author's own).

## Consequences

- The published crates do not contain the note; their README links it.

Revisit: the wording, if a licence or the owner of the names changes; `TRADEMARKS.md` here and in rcad-kernel. Cheap.

## Sources

- [rcad-kernel's TRADEMARKS.md](https://github.com/oakprow-labs/rcad-kernel/blob/gpullela/dev/TRADEMARKS.md).
- [Apache License 2.0](../../crates/client/LICENSE), section 6: no permission to use the licensor's names, except to describe the origin of the work.
- [AGPL version 3](../../LICENSE): its grants are of copyright and patent permissions, sections 2 and 11.
