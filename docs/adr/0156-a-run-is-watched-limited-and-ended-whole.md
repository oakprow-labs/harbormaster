# 156. A run is watched, limited and ended whole

Status: proposed, 2026-12-28. Adds to [ADR 0155](0155-who-is-woken-and-when-not.md).

## Context

- The rules decide whom to start. This part looks at the board, starts programs and ends them. No agent may run without a limit, start twice, or go on after the switch is off.
- The repo forbids `unsafe`, and the standard library can put a program in a process group but cannot signal the group.
- The search for pings and the list of a task's notes each read every note on the server.
- A waker can die at any moment, and process ids are used again.

## Decision

- **Order.** Each look reads the switch, then the board. Before each start the switch is read again, then the state is written, then the program is started. If a read fails there is no board and nobody is started. If a write fails, all runs are ended whole, also when the end of one cannot be written either, and the program exits with an error.
- **The group is on disk before the agent begins.** A run begins as `/bin/sh` with a fixed text, which waits for one word through a pipe. The waker writes the process group to the state and then sends the word; the shell becomes the program and keeps its process id. If the waker dies first, the pipe closes and the shell ends. So a state with no group means that the agent never began. The program and its arguments are positional parameters, which the shell does not read as commands.
- **Pace.** The next look waits at least the poll interval and ten times the length of the last look, failed or not. After failures in a row the interval doubles, up to 5 minutes. One answer may take 120 s and have 64 MiB. A task with more pings than any session allows is not counted again.
- **The switch.** Once seen off, that is written to the state, running agents finish, and the program ends with code 0. A later start ends at once, whatever the board says.
- **What an agent gets.** Its program and arguments from the config, the waker's environment, and `HARBORMASTER_WAKER_SESSION`, `_TASK`, `_TASKS`, `_NOTE`, `_NOTE_TASK` and `_PINGS`. An id that there is none of is not set.
- **Output.** One file for each session, with the first 1 MiB of its last run. The file name has only letters, digits and a hash of the session's name.
- **Ending a run.** The system's `kill` program sends TERM to the group and KILL 5 seconds later. This also happens after a good end, for what the agent left behind. While `kill` cannot be started it is tried again. At launch the waker tries it on a process of its own, and does not run if it fails.
- **Is a run over?** Its standard input is an empty file that it holds a lock on. The lock is gone when the last process with that input is gone. An agent can let go of its input and go on, so the state also has the process group. For a new waker a run of the last one is over only when the lock is free and no such group exists. If that cannot be told, the run is not over.
- **Whose group is it?** While the lock is held, the run is there and its group is ended when the time limit has passed. If the lock is free, the group is ended only if its first process began when the run did, by what `ps` says. If not, the number may be that of another program: nothing is signalled, the session is held, and the log names the group.
- **How a run counts.** A run whose end nobody saw counts as failed. A run that the waker cut off because it was asked to end counts as neither good nor failed.
- **Windows.** `run` is refused. `check` works.

## Rejected

- Starting the program directly and writing its group right after: a waker that dies between the two leaves an agent that nobody knows of. A second one could start beside it, and the first would have no limit.
- A shell that writes its own id to a file and goes on: the agent could begin although its waker is gone, and there would be a second file to keep in step with the state.
- Holding the session whenever no group is known: a person would have to clear it after a crash in which no agent began.
- Only a process id or group in the state: after a restart of the machine the number can belong to another program, which would then be ended.
- Only the lock: an agent that redirects its input loses it, and a second run would start beside it.
- Taking a group as another program's, and the session as free, because its first process seems to have begun later: a clock that was set forward would look the same and allow a second run.
- Clearing the `running` mark at each launch: an agent that outlived its waker would get a second one beside it.
- Staying up while the switch is off: it would hold the state file that a person has to change to start again.
- A crate for signals: a new dependency for one call. A command line for `kill` that a shell reads: its text would be made at run time.
- Leaving the agents running when the waker is asked to end: nobody would enforce their limit.
- Ending runs on Windows one process at a time: what they started would go on.

The alternatives are the author's own; no source gives them.

## Consequences

- A process that leaves the group on purpose is not ended. If it still has the run's input, its session stays held.
- If the waker is killed by force, its agents go on with no limit until a waker is started again. Their output has no reader any more, so they may end when they write.
- An agent that ends after its waker died can leave something in the background. The next waker holds the session until that is gone, and cannot always end it.
- After a restart of the machine the group number of an old run may be in use by another program. The session is then held until that program ends or a person clears it. The same holds for dead processes that nobody collects, as in a container without an init program.
- If the clock was changed during a run that let go of its input, its age does not fit any more: the session is held and the run has to be ended by hand.
- A crash between the write of the start and the word to the shell loses that wake. It counts as a failed run.
- The shell can add variables of its own to the agent's environment, such as `PWD` and `SHLVL`. Where it is dash, it also drops every variable whose name is not a plain shell name, for example one with a dot.
- A missing program, or a file that may not be started, is seen before the shell. If only the system can tell, as with a script whose interpreter is missing, the run ends with 126 or 127, which an agent can also give by itself. The log says so, and the shell's reason is in the output file.
- After an agent has ended, its group is signalled by number. While something is left in the group the number is not given out again; if nothing is left, another group could only have it if the numbers wrapped around in that moment.
- A new waker may signal a number that belongs to another group by now, if everything of an old run has left its group but still holds the input. `kill` reaches only programs that the waker's user may signal.
- An agent that became another user cannot be signalled, and its group looks gone.
- The input file is open for writing too, so an agent could write to it or give up its own lock on purpose. A second handle that can only read would not share the lock. The check of the group covers this as it covers a closed input.
- The commands that stop, start and show the waker are still to come. Until then only deleting the state clears the mark of the switch, and that also forgets all counts.

Tests: `crates/waker/tests/run` with a real server and real programs, a unit test in `agent.rs` for a waker that dies before the word, `crates/waker/tests/pace.rs`, and a second sample of the state file. No test covers a machine whose `kill` does not work.

Revisit: if agents must run on Windows, with job objects from a crate we accept; the change is in `agent.rs`. Also when the server can list the notes since a given moment: that takes the place of the search in `board.rs`. Both are cheap to change. The names of the environment variables are not, once agents use them.
