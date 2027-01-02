# 193. One page sets up one machine, and the release archive holds the skill

Status: accepted, 2027-01-01.

## Context
A new user had to guess where the board lives, how the server starts after a reboot and how to keep a backup. The skill file for agents was only in the repository.

## Decision
- `docs/ONE-MACHINE.md` describes one fixed setup for the first release after 0.2.0-alpha.3, with notes for users of alpha.3.
- Programs go to `~/.local/bin`, the board and its backups under `~/.local/share/harbormaster`.
- The server and the backup timer are systemd user units, kept running with linger.
- A backup runs every hour. It is restored into memory and its counts are compared before any old one is removed. 48 good copies and the newest failed one are kept.
- If the server is not listening yet, the backup script tries again.
- The release archive holds `skills/harbormaster/SKILL.md`, under the same path as in the repository. Packing fails without it.

## Rejected
- Describing alpha.3 as if it had this work: its users would look for messages that it does not print.
- The system-wide unit with its own user: `docs/RUNBOOK.md` covers that, for several machines.
- `Restart=` on the backup unit: it would repeat a failing check without end.

## Consequences
- No workflow runs `scripts/test_one_machine.py`, as the workflow files name their tests and are protected.
- macOS and Windows have no such page yet.
- Revisit: when a release after this one is out; remove the notes for alpha.3 from the page. Cheap to change.
