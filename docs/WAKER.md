# Starting an agent when the board has work for it

`harbormaster-waker` runs on a machine that has agents. It looks at the board every few seconds and starts an agent when a task or a note is for it. It is optional, and the server does not know about it: it asks like any other client.

It is built to do too little rather than too much. Whenever something is unknown, nobody is started.

It runs on Linux and macOS, not on Windows, where it could not end an agent with everything that the agent started. **It has only been used on Linux so far.** On macOS only its tests have been run. From a Windows machine, `stop` and `switch-on` work.

## What starts an agent
Only the sessions in the config file can be started, each at most once at a time. Three things start one:

- **An open task whose `assignee` is the session**, such as `pc/alice`. A task for the bare machine `pc` starts nobody, unless one session has `machine-tasks = yes`. A task for nobody starts nobody.
- **A task whose claim has ended**: a task that is for the session in the same way, that the session itself claimed, and whose lease ended a minute ago or more. So an agent that died with a task is followed by another, which [takes it over](USAGE.md).
- **A ping**: a note whose text begins with `@pc/alice`, followed by white space, `:`, `,` or nothing. Put it on the task that it is about (`insert_note_on_task`, or `note_add` with `about`).

A session's own note does not start it. The same text again, by the same author and about the same task, does not either. What arrives during a run is put together into one more run.

When the waker looks for the first time for a session, the pings that are already there count as handled. Open tasks and ended claims still start it.

Whether a claim has ended is decided by the clock of the server, never by the one of the waker's machine. A live claim starts nobody, however long it has been since anybody renewed it. A server up to `0.2.0-alpha.3` does not say its time, and with one no ended claim starts anybody. Right before a start the waker reads the switch and the task again, and if the task was claimed, taken over, renewed or changed since the look, it waits for the next one. A claim by another session starts nobody, so a task for the machine `pc` that `pc/bob` held does not start `pc/alice`. Neither does a claim on a task that is for nobody, or a claim without a lease, which an old server may have stored.

## Set it up
1. Build it on the machine with the agents, from the same commit as the server. It is not on crates.io. For the released version, write `--tag v0.2.0-alpha.3` in place of `--rev COMMIT`:

   ```sh
   cargo install --locked --git https://github.com/oakprow-labs/harbormaster --rev COMMIT harbormaster-waker
   ```

2. Write a config file. This one has every key except the two that [keep a stream](#keep-what-an-agent-prints), and every number is the default:

   ```ini
   poll-seconds = 10
   runs-per-hour = 20

   [pc/alice]
   program = /usr/local/bin/my-agent
   arg = --once
   arg = Your name on the board is in HARBORMASTER_WAKER_SESSION. Do what is there for you.
   dir = /home/me/work
   machine-tasks = no
   runs-per-hour = 6
   taskless-ping-runs-per-hour = 2
   pings-per-task = 10
   starts-per-task = 3
   failures = 5
   run-minutes = 60
   ```

3. Check it. `check` also looks whether each program and folder is there:

   ```sh
   harbormaster-waker check waker.conf
   ```

4. Make a folder for the waker's state, turn the switch on, see what would happen, and start it:

   ```sh
   mkdir -p ~/.local/state/harbormaster-waker
   harbormaster-waker switch-on 127.0.0.1:7878
   harbormaster-waker run --dry-run 127.0.0.1:7878 waker.conf ~/.local/state/harbormaster-waker
   harbormaster-waker run 127.0.0.1:7878 waker.conf ~/.local/state/harbormaster-waker
   ```

The server is an IP address and a port, never a name. `--dry-run` looks once, says who would be started, and writes nothing. The config is read once, so start the waker again after a change.

`program` and `dir` are whole paths. Each `arg` line is one argument, spaces included. No shell reads them, and nothing from the board is ever put into them.

### What the agent gets
| Variable | Value |
|---|---|
| `HARBORMASTER_WAKER_SESSION` | its name, such as `pc/alice` |
| `HARBORMASTER_WAKER_TASK` | the id of one task for it, open or with an ended claim, if there is one |
| `HARBORMASTER_WAKER_TASKS` | how many there are |
| `HARBORMASTER_WAKER_NOTE` | the id of the first ping, if there is one |
| `HARBORMASTER_WAKER_NOTE_TASK` | the task that this ping is about, if any |
| `HARBORMASTER_WAKER_PINGS` | how many different pings this run answers |

Where `/bin/sh` is dash, as on Debian and Ubuntu, environment variables whose names are not plain shell names, for example with a dot, do not reach the agent.

It reads everything else from the board itself. It must work under the name in `HARBORMASTER_WAKER_SESSION`: a task for `pc/alice` cannot be claimed by `pc/alice-7f3c`. Its standard input is empty. What it prints goes to a file `output-….log` in the waker's folder, which holds the last run only, and at most its first 1 MiB. A session can [keep its standard output apart](#keep-what-an-agent-prints).

## Keep what an agent prints
The waker can keep the standard output of each run in a folder of its own, for other programs to read. It is meant for Claude Code, which prints one line of JSON for each step, and [ATIF.md](ATIF.md) says how to make a log of each run from it and flag loops. It is off unless you ask for it with two keys:

```ini
streams = /home/me/.local/state/harbormaster-streams

[pc/alice]
program = /usr/local/bin/claude
arg = -p
arg = --output-format
arg = stream-json
arg = --verbose
arg = Look at your tasks and pings on the board.
stream = claude
```

`streams` goes above the first session and is a whole path. Make the folder yourself. It cannot be the waker's state folder or lie in it; the waker does not start then. Give each waker its own: a waker does not know the runs of another, and would remove their folders also while they go on. Better put it on another file system, so that it cannot fill the disk that the state is on.

**The stream is kept as printed, with nothing masked.** It has whatever the agent printed, secrets included. Only your user can read it. The [ATIF writer](ATIF.md) keeps it after it has made the log, and removes it 14 days after the log last changed, or with the log. Newer runs push it out sooner when they need the room, and without the writer only they remove it ([ATIF.md](ATIF.md#the-raw-output)). Claude Code also keeps transcripts of its own, which harbormaster does not touch.

Each run gets a folder named for the session and the start time, with:

- `about.json`: the session, the folder the agent works in, when it started and by when it has ended, and the task and note that woke it.
- `stream.jsonl`: the standard output, at most 32 MiB. What comes after that is left out, with no line that says so, and the agent goes on.
- `end.json`, once the run is over: how it ended, and whether the stream is cut.

Errors go to `output-….log` as before.

`end.json` looks like `{"format":1,"outcome":"completed","cut":false}`. It is there whole or not at all, and nothing is added to the stream after it. `outcome` is one of:

| `outcome` | The run |
|---|---|
| `completed` | ended well |
| `failed` | ended with an error, or took too long |
| `cancelled` | was ended by the waker because the waker ended |
| `lost` | was started by an earlier waker, so how it ended is not known |

`cut` is true if the stream may lack a part of what was printed: it reached its limit, a write failed, or the waker stopped reading before the end. For `lost` it is always true. A waker that is killed writes nothing; the next one writes `lost` when it sees that the run is over. A run can be left with no `end.json`: the state or the disk failed, a run did not end in the time that a waker has to end, or `stop --now` or `forget-run` took the run of a killed waker out of the state. An end that cannot be written is one line in the log, and nothing else changes.

All streams together have at most 256 MiB and 100 folders, to which the small `about.json` and `end.json` files can add a little. Before a run, the oldest folders of runs that are over are removed until one more fits. A run that goes on counts as 32 MiB, so at most eight runs keep a stream at once. Removing deletes only `about.json`, `stream.jsonl`, `end.json` and `end.json.new` (an end that was not finished), and then the folder if it is empty. Links and other names are left alone.

**A stream never holds up an agent.** If its folder cannot be made or there is no room, the run goes on without a stream: the log says so in one line, and the output goes to `output-….log` as always.

One thing differs for such a session: its errors go into a socket, so a script that opens `/dev/stderr` by its path fails.

## The limits
| Limit | Key | Default | Then |
|---|---|---|---|
| Runs of one session at a time | | 1 | the rest waits for one more run |
| Runs of one session in any 60 minutes | `runs-per-hour` in its part | 6 | it waits |
| Runs of all sessions in any 60 minutes | `runs-per-hour` at the top | 20 | all wait |
| Runs in any 60 minutes because of pings about no task | `taskless-ping-runs-per-hour` | 2 | such pings wait |
| Pings on one task, by anybody and for anybody | `pings-per-task` | 10 | from the 11th on, pings on it start nobody |
| Starts for one task at the same version, where a claim is no change | `starts-per-task` | 3 | it is left alone until it changes |
| Failures in a row | `failures` | 5 | the session is left alone until a person uses `reset` |
| Time of one run, in minutes | `run-minutes` | 60 | the run is ended, with its whole process group |
| Time between two looks, in seconds | `poll-seconds` | 10 | at least ten times as long as the last look took |

- A run fails if it cannot start, ends with an error or takes too long. After a failure the session waits one minute, then two, four and so on, up to an hour.
- An agent that claims its task and dies every time is stopped by `starts-per-task`: the count stays when the task is claimed and taken over. It also stays if a person gives the task out again and the session claims it before the waker has started anyone for that version: once that claim ends, the task is held as having had all its starts. Giving it out again starts the count again. An agent that ends with an error is also slowed by the waits above.
- The pings on a task are counted on the board, so that limit also holds between two machines. The others are for one waker.
- The counts are in the state folder and hold after a restart. If the clock is set back, earlier runs still count.
- If the board cannot be read, nobody is started. The waker tries again, after longer and longer waits.
- If the state cannot be read or written, the waker ends its runs and exits with an error.

## Stop everything
```sh
harbormaster-waker stop 127.0.0.1:7878
```

**This stops the waking on every machine.** It cancels the task `harbormaster-waker-switch`. Every waker reads that task at each look and again right before each start. Agents are started only while it is open; if it is missing or in any other state, nobody is. Runs that are going on may finish, and then the waker exits.

To end the agents on this machine too, at once:

```sh
harbormaster-waker stop --now 127.0.0.1:7878 ~/.local/state/harbormaster-waker
```

This also ends the waker here and the process groups of its runs, also of runs that an earlier waker left. It works without the board, but then it fails and says that other machines may go on. Agents on other machines finish by themselves; use `stop --now` there as well.

**Do not interrupt `stop --now`.** A run that ignores the request to end is only ended by force a few seconds later. If you did interrupt it, run it again or use `status`, and end by hand the process groups that it names.

**It does not see a program that an agent moved out of its process group**, for example with `setsid`. Such a program may go on after `stop --now` and after the time limit of a run. On Linux this lists the processes that still have the variable every agent gets, unless they removed it:

```sh
grep -lsz '^HARBORMASTER_WAKER_SESSION=' /proc/[0-9]*/environ
```

If a service manager starts the waker again at once, stop the service first. Otherwise `stop --now` can fail after a minute, and then the stop is not noted on this machine.

Without the program, any client that cancels `harbormaster-waker-switch` does the same as `stop`. The switch is a task for `nobody:waker-switch`, so that nobody claims it by mistake.

### Start again
A waker that has seen the switch off stays stopped, also if somebody opens the switch again. A person has to start it on its machine:

```sh
harbormaster-waker switch-on 127.0.0.1:7878
harbormaster-waker start 127.0.0.1:7878 ~/.local/state/harbormaster-waker
```

`switch-on` is for all machines, `start` for this one. After that use `run`. Tasks and pings that came meanwhile count then: at most one run for each session at first.

A waker that did not run during the stop has not seen it. It starts agents as soon as the switch is on and it runs.

`switch-on` cannot open the switch if somebody finished it as `done`, as such a task cannot be reopened. Then no waker of this board starts anybody any more.

## See what it does
```sh
harbormaster-waker status 127.0.0.1:7878 waker.conf ~/.local/state/harbormaster-waker
```

It shows the switch, the waker, the runs, how much of each limit is used, and what is held back and why. The waker itself writes its log to standard error: each start and end, and each cause that holds somebody back, once.

| What it says | What to do |
|---|---|
| task "t1" at version 3 had all its starts | see why its agents end, then give it out again: `task_assign` to the same name, once no claim on it is live |
| failed too often in a row | read the `output-….log` of the session, see to the cause, end the waker, then `harbormaster-waker reset <folder> pc/alice` |
| held back: process group 4321 is in use | see below |
| the state file is damaged | see to it that no agent runs any more, then move the file `state` away. All counts start again, and a stop is forgotten too |

`reset`, `forget-run` and `start` need the waker to be ended first: with Ctrl-C, or by its service manager. That ends its runs too.

**A process group that is in use.** The waker was killed during a run, and the number of that run's group is still in use. That can be what is left of the run, or, after a restart of the machine, any other program. The waker cannot tell, so it neither ends it nor starts the session. Look at it:

```sh
ps -A -o pid,pgid,etime,args | awk '$2 == 4321'
```

If it is what is left of the run, end it. If it is another program, end the waker and use `harbormaster-waker forget-run <folder> pc/alice`. A run that surely goes on is not forgotten.

## As a service
**Do not let a service manager start it again whatever happened.** After a stop the waker exits without an error. A manager that always restarts it would do so again and again; nobody is started, but the log fills up. Restart it only after an error: `Restart=on-failure` in systemd, or `KeepAlive` with `SuccessfulExit` set to false in launchd.

A systemd unit, `~/.config/systemd/user/harbormaster-waker.service`:

```ini
[Unit]
Description=harbormaster waker

[Service]
ExecStart=%h/.cargo/bin/harbormaster-waker run 127.0.0.1:7878 %h/waker.conf %h/.local/state/harbormaster-waker
Restart=on-failure
RestartSec=60
KillMode=mixed

[Install]
WantedBy=default.target
```

A user unit like this one starts without a login only after `loginctl enable-linger`. This was not tried through a reboot.

`KillMode=mixed` lets the waker end its runs itself. **Not run:** the unit was only checked with `systemd-analyze verify`, and nothing was tried with launchd.

## Known limits
- A task of an agent that died waits until its claim has ended, which can be 8 hours after the last claim or renewal.
- A claim made or taken over in the moment between the last read of a task and the start of its agent is not seen, and that agent starts beside its holder.
- **There is no login yet.** Whoever can reach the board can assign a task to a listed session, ping it, and turn the switch on or off.
- **A ping gives no permission.** Notes and briefs come from other agents. What the agent may do is up to how you start it.
- An agent runs as the same user as the waker. `run`, `switch-on`, `start`, `reset` and `forget-run` refuse if an agent of a waker calls them, but that only prevents mistakes. An agent that means it can get round it, or change the config and the state.
- The same ping in other words is a new one. Only the limits hold it.
- With the waker or the server of `0.2.0-alpha.3`, a task whose agent died while holding it starts nobody. It stays `claimed`, also after the lease ends. Once the lease has ended, open it again with `task_assign`, with the session as the `assignee`, or ping the session.
- A waker that dies right between writing the state and starting the agent loses that start and counts it as a failed run, because it cannot know whether the agent began. A ping it answered is not tried again. An open task is, up to its limit.
- The last 5000 different pings are remembered for each session. When older ones are forgotten, nothing that arrived as early as they did starts the session any more, but the same text in a later note counts as new.
- One state folder is one waker. A second waker with another folder and the same sessions has its own counts and its own stop.
- An agent can move a program out of its process group. The waker cannot end that program, and does not start the session again while it still has its standard input open. If it has closed that too, neither the waker nor `stop --now` sees it, and the session may be started again.
- As long as the standard input of a run is open, the waker takes the process group in its state for that of the run. If a program left the group with that input, and the system has since given the number to another program of the same user, that program would be ended. This is very unlikely.
- A full disk can stop the waker from writing its state, and then it ends all agents. The limits on streams make that less likely to be their doing, but do not rule it out.
- `check` does not look at the `streams` folder.
- Each look searches all notes on the board. On a large board the waker therefore looks less often.
- **One answer of the server may have 64 MiB.** Notes are never removed, so a board can grow past that, and a note can have almost 1 MiB.
- When the pings are longer than that, or the notes of a task that has a new ping, the waker asks for the server's [backup](USAGE.md#back-up) instead, reads it line by line and writes none of it to disk. No ping is lost, but **looks get slower**: the server reads and sends the whole board, briefs included, and holds it in memory meanwhile. The pings stay that long, so this goes on at every look.
- The backup has to arrive within 120 seconds, and the server must be able to make it ([Back up](USAGE.md#back-up)). Of each ping for a listed session the waker keeps the ids, not the text, and for each task a count. That may take 64 MiB, which is some hundred thousand such pings, or about 30,000 whose ids are as long as an id may be. Past any of these, every look fails, **nobody is started**, and the log line has `the pings on the board:`.
- The open tasks and the claimed tasks each come in one answer, without their briefs: about 200,000 ordinary ones, or 65 with very long titles. When they are longer, every look fails and **nobody is started**, and the log says which of the two it is. A cancel takes an open task, or one whose claim has ended, out of these lists.
- Anyone who can reach the server can write enough notes or tasks to get to any of these.
