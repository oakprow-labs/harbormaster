# 194. A failed restore leaves the board where it is

Status: accepted, 2027-01-01.

## Context
Reviews of the everyday changes left a few points open. The restore steps of the one-machine page went on after a failed restore and started the server on a new, empty board. A waker's first look that ended early lost pings that came before the next look.

## Decision
- The page restores into a folder beside the board first. It stops the server and swaps the files only if that worked.
- The waker saves what it saw at its first look before it starts anything.
- A `task_done`, `task_fail`, `task_release` or `note_add` that is refused on a task that does not exist says that there is no such task.

## Rejected
- Moving the board away first and chaining the steps with `&&`: a reboot after a failed restore would start the enabled server on a new, empty board.
- Saving the first look only where it returns early: there are four such places, and a new one could miss it.

## Consequences
- A failed restore leaves an `old-` folder that holds only an empty `new/`.
- The order of the two list requests in a look is tested by the requests themselves. No behaviour depends on it any more.
- Revisit: if `restore` can write beside a board and swap by itself; the page then needs one command. Cheap to change.
