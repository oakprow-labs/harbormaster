# 206. A shell that cannot start an agent ends with 126 or 127

Status: accepted, 2027-01-01.

## Context

A run begins as `/bin/sh`, which waits for the word and then becomes the agent with `exec`. The waker takes the exit codes 126 and 127 as "could not start". On macOS `/bin/sh` is bash 3.2. There a program that is present and executable, but whose interpreter is missing, gave 1, which is also what an agent can end with.

The source of [bash 3.2.57](https://ftp.gnu.org/gnu/bash/bash-3.2.57.tar.gz) shows why. In `builtins/exec.def`, `exec` starts from the code 1 and changes it only if the file is not found or not executable. A script that is not interactive then ends at once, unless the option `execfail` is on. It makes no difference whether `exec` stands in an `&&` list. The same file of bash 4.0 reads the same. dash, busybox and bash 5.2 gave 126 or 127 when tried.

On macOS `[ /dev/fd/0 -ef FILE ]` was also false for the input of an agent. Why was not found out.

## Decision

- In bash the shell turns `execfail` on before `exec`. What follows `exec` runs only if the program was not started, so a code there of 125 or less becomes 126.
- The exit code of an agent is never looked at by the shell, as the shell is the agent by then. No process is added.
- A test shows through the lock itself, and not through `/dev/fd`, that the input of an agent is the locked file: the waker is killed, a second opener is refused, the agent reads what was written to the file, and the lock is free once the agent closes its input. It runs on Linux and macOS. The older test stays as it was, on Linux only, and its other three checks also run everywhere.

## Rejected

- `if ...; then exec ...; fi`, or `exec` on a line of its own: bash 3.2 ends with 1 all the same.
- A trap on the end of the shell: bash 3.2 drops its traps before `exec`.
- `exec env PROGRAM`: `env` takes a path with `=` in it for a variable.
- Taking 1 as "could not start" in the waker: it hides an agent that ends with 1.
- A shell that stays and passes on the exit code: a second process beside each agent.
- `execfail` only in bash 3.2: 4.0 has the same fault, and the versions from 4.1 to 5.1 were not checked.

## Consequences

- This was not run on macOS or with bash 3.2 before it was merged. On Linux a test imitates the `exec` of bash 3.2 as its source has it. The tests with real shells run on macOS for a pull request into `main`.
- If `/bin/sh` is bash 4.1 or newer and the waker's own environment has `BASHOPTS`, the agent finds `execfail` in it too. A bash script then goes on after an `exec` that failed.
- Revisit: when `/bin/sh` of every supported system gives 126 or 127 by itself, remove the option and the lines after `exec` in `crates/waker/src/agent.rs`; cheap to reverse.
