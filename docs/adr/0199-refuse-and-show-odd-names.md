# 199. Restore and start refuse what could empty a file, and odd names are quoted

Status: proposed, 2027-01-02.

## Context
A restore could delete or empty files that no restore had made. Several starts on one empty MVCC file could fail with "database is locked". Task ids, holder names and unknown tool names reached refusal texts as they were, so a line end in one read as text of the tool.

## Decision
- A restore refuses, before clearing anything, a URL with no path or naming a directory, and a work folder or lock file that is a link (for the work folder, also a plain file). It does not empty the lock file.
- An empty MVCC file is filled in place under the lock file, and is not opened without it. Making a database leaves the mode of its log alone.
- MCP refusals show every such name by the rule already used for task ids: quoted if odd, cut if long.
- The waker puts a ping copy without an arrival time last, and `stop --now` notes an ended run as over.

## Rejected
All of these are the author's own.
- Following a linked work folder: the restore would clear a directory elsewhere.
- Starting on an empty file without the lock, as before: another program may be filling it.
- Refusing odd or long names as invalid: it would change the codes that clients get.

## Consequences
- Somebody who linked the work folder on purpose has to move the link away.
- A script that compares refusal texts sees a difference for odd names; programs should go by the code.
- A start on an empty file can now fail where it used to go on.

Revisit: if people need the work folder on another disk, add a setting for it in the restore command rather than following a link.
