# 211. A replaced or removed log is read again from its start

Status: accepted, 2027-01-02.

## Context

- `harbormaster-analyzer follow` keeps the place it has read to in each log (ADR 0176). It started over only if the log got shorter.
- A log that was renamed over, or removed and written again, was read on from that place, and failures before it were missed.
- ext4 often gives a new file the inode number of a removed one.

## Decision

- A log is read again from its start, with fresh rules, if it got shorter, was gone at a look, or its device, inode number or creation time differ from those of the look before.
- A flag that was printed is not printed again, and a run that is done stays done.
- `check` goes on opening whatever it is given.

## Rejected

- Comparing digests of the bytes already read, to notice a file written anew in place: about a hundred lines and more reads at each look, for a case no program in the repository makes (author's own).
- Device and inode number alone: a new file can get the number of a removed one (author's own).
- Making `check` refuse what is not a plain file: it would take away links and `/dev/stdin` (author's own).

## Consequences

- A log rewritten in place, and not shorter, is not noticed.
- Without creation times, or with both files made within one step of the file system's clock, a reused inode number hides the new file.
- A file system whose inode numbers or creation times change between looks would make every look start over, so a large log would not be read past its first part. Not tested.
- Revisit: a program starts rewriting logs in place, or such a file system is met; change what `Reading::read` compares in `crates/analyzer/src/follow.rs`. It is cheap to reverse, as no format or public name depends on it.