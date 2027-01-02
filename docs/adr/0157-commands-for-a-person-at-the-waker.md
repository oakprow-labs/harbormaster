# 157. Commands for a person at the waker

Status: accepted, 2026-12-28. Builds on [ADR 0155](0155-who-is-woken-and-when-not.md).

## Context

The waker starts agents only while the task `harbormaster-waker-switch` is open. Once it has seen the switch off it stays stopped, also after a restart. A person needs commands to stop it, to start it again, and to see what it does. A running waker has the lock of its state.

## Decision

- `stop` cancels the switch, for all machines. A missing switch is off and stays missing.
- `switch-on` makes or reopens the switch, for all machines. `start` clears the stop on one machine and needs the switch to be on. Neither does the work of the other.
- The switch is assigned to `nobody:waker-switch`. The config allows no `:` in a session's name, so no listed session can have it.
- `stop --now` asks this machine's waker to end, takes the lock, writes the stop to the state and ends the process groups of the runs that an earlier waker left. The board is asked at the same time. If the board does not answer, the local part is still done and the command fails.
- `stop --now` says only what it knows: the waker and the process groups of its runs are over. A program that an agent moved out of its group is not seen, and the answer and the manual say so.
- The waker writes its process id into the lock file. Whoever takes the lock empties the file first. A process is sent TERM only if the name of its program is that of the waker.
- `status` and `run --dry-run` read the state without the lock. Each write puts a whole new file in its place, so they never see half of one. They do not try the lock of a run either: that could make a start fail at that moment.
- `reset`, `forget-run` and `start` change the state, so they need the waker to have ended.
- `forget-run` lets go of a run only if nothing of it is known to go on. A group that began with the run, or a locked input file, is refused.
- `status` advises `forget-run` only if no waker runs. Beside a waker, a run whose time does not fit can be a healthy one, as somebody may have set the clock.
- `run`, `switch-on`, `start`, `reset` and `forget-run` refuse if `HARBORMASTER_WAKER_SESSION` is set, which every agent of a waker has. This prevents mistakes; it is no protection.
- `check` looks whether each program and folder is there, by the same rule as a start.

## Rejected

All of these are the author's own.

- `stop` makes a missing switch and cancels it. A task can only be made open, so waking would be on for a moment.
- `start` opens the switch. A person who sees to one machine would turn waking on for all of them.
- The assignee `nobody`. Sessions called `nobody` or `nobody/x` could claim it.
- A process id file of its own. It could disagree with the lock.
- Telling an old process id by the time the process began. A clock that was set would hide a waker that runs.
- A way to give a running waker commands, such as a socket. It is one more thing that can fail, for commands that are rarely needed.
- `forget-run` for any run. A mistake would put two agents at work under one name.
- Having `stop --now` look for programs that left their group by the variable in their environment. A program can remove it and systems show it in different ways, so an empty answer would again claim too much. The manual gives the search to a person.

## Consequences

- `reset` and `forget-run` need the waker to be ended, and that ends its other runs.
- A switch that somebody finished as `done` cannot be opened again, and then no waker of that board starts anybody. That is the safe side.
- Tasks and pings that came during a stop count when the waker starts again, within the limits.
- A program file with another name is not found by `stop --now`, which then says to end it by hand.
- A service manager that starts the waker again at once can keep the lock from `stop --now`. It then fails after a minute without having noted the stop on this machine, and says so.
- Nothing of this has run on macOS yet.

Revisit: if people often need `reset` while other agents work; a request file in the state folder that the waker reads at each look would do, and is cheap to add. If agents are found to leave programs outside their group; running each agent in a container or a service unit of the system would hold them, set up in the config's `program`. If the server gets a login, the switch can be limited to people.

Edit (2026-12-30): `stop --now` also notes a run as over if it finds nothing left of it. Until now such a run stayed noted as going on, and the next waker counted it as failed. Now it counts as neither failed nor well, like a run that `stop --now` ends.
