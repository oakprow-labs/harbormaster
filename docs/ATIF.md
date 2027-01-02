# Keeping a log of agent runs, and flagging loops

Two optional programs watch the runs that [`harbormaster-waker`](WAKER.md) starts:

- `harbormaster-atif-writer` turns what Claude Code prints into one log for each run, in the [ATIF 2](https://github.com/harbor-framework/atif) format.
- `harbormaster-analyzer` reads the logs and raises a **flag** when a run keeps failing the same way, or when its log is incomplete.

Neither stands between the agent and anything it needs: an agent goes on whether they run or not. Neither opens a network connection, and nothing goes to the board. A flag only tells you; it stops nothing.

## What is kept
**Both are kept: the clean log, and beside it the raw output.** The raw output has everything that the agent printed, secrets and subagent prompts included, **with nothing masked**. Only your user can read it. It is kept in case the log does not show enough. How long, and how to remove it, is under [The raw output](#the-raw-output).

**Hiding secrets cannot find every one.** Treat the logs as if they can hold a password or a key, and do not share one before you have read it.

| In the log | How much |
|---|---|
| Tool names, whether an action failed, times, model, agent version, reported token totals and cost | in full |
| File paths and the work folder | in full, secrets masked |
| The session and the task that woke the run | in full |
| Shell commands | secrets masked; the first 3 KiB and the last 1 KiB |
| Output of shell commands, and of any action that failed | secrets masked; the first 1 KiB and the last 3 KiB |
| The agent's own text | secrets masked; the first 1 KiB and the last 1 KiB |
| Other arguments of a tool call | the first 20 by name, secrets masked; the first and last 100 bytes of each |
| Other output (files read, web pages), contents of writes and edits, prompts given to a subagent | only the size |
| The prompt of the run, the agent's reasoning, system text, images | not their text |

Much of what was masked, cut or left out is marked in the log, but not all of it. The work folder, the model, the agent version, names and ids are masked without a mark, and the prompt of the run, the reasoning and system text are left out without one. So **no mark does not mean that nothing is missing**. A file's text can still get in: through a shell command or its output, an error message, or the agent's own words. Which forms of secret are missed is listed in [ADR 0165](adr/0165-secrets-are-masked-before-text-is-cut.md).

Claude Code also keeps transcripts of its own, which harbormaster does not touch.

### The raw output
The raw output of one run lies in a folder of your `streams` folder, such as `~/.local/state/harbormaster-streams/RUN/`, where `RUN` is the name of the folder of its log. `stream.jsonl` there is what the agent printed, up to 32 MiB. `about.json` and `end.json` say which run it was and how it ended.

It is removed:

- **14 days after its log last changed**, together with its log. `follow` does this once an hour.
- **Sooner when newer runs need the room.** All raw output together has at most 256 MiB and 100 folders, and the waker removes the oldest runs that are over.
- **With its log, when the log goes by size** (all logs together have at most 1 GiB).

Nothing removes it by age while the writer does not run, and `clean` removes logs only. A run that is broken (the writer says so) or left alone (its stream no longer matches its log) keeps its raw output until the waker needs the room.

**To look something up** that the log leaves out or cuts, search `stream.jsonl`. For a tool call, take its `action_id` from the log and keep the quotes:

```sh
grep -F '"ID"' ~/.local/state/harbormaster-streams/RUN/stream.jsonl
```

It prints the lines of the call and of its result, whole and **with any secrets in them**. A line is JSON, so line ends in an output show as `\n`. For other text, search for some words of it.

**To remove the raw output of ended runs at once**, also while the writer runs:

```sh
cd ~/.local/state/harbormaster-streams &&
for run in *; do
  if tail -n 1 ~/.local/state/harbormaster-logs/"$run"/log.atif-e.jsonl 2>/dev/null |
    grep -q "^{\"event\":{\"event_id\":\"end\",.*\"trajectory_id\":\"$run\",\"type\":\"event\"}\$"
  then rm -r -- "$run"; fi
done
```

It removes a run only if the last line of its log ends the run. The logs stay, also when the writer is started again, but nothing more can be looked up.

- **Do not remove the folder of a run that is still going.** Its log ends early, marked as cut, and the rest of what the agent prints is lost.
- To delete a log by hand, delete its raw folder first. Otherwise a writer that is started again can write the log anew.

## Set it up
You need a waker that works, as [WAKER.md](WAKER.md) says, on Linux or macOS. **This has only been run on Linux, with a script in the place of Claude Code.**

1. Build the two programs from the same commit as the waker. They are not on crates.io. For the released version, write `--tag v0.2.0-alpha.3` in place of `--rev COMMIT`:

   ```sh
   cargo install --locked --git https://github.com/oakprow-labs/harbormaster --rev COMMIT harbormaster-atif-writer harbormaster-analyzer
   ```

2. Make two folders: one for the raw streams, one for the logs. Neither may lie in the other or in the waker's state folder, and the writer refuses one that others can write to.

   ```sh
   mkdir -p ~/.local/state/harbormaster-streams ~/.local/state/harbormaster-logs
   chmod 700 ~/.local/state/harbormaster-streams ~/.local/state/harbormaster-logs
   ```

   **Better put both on another file system than the waker's state.** A waker that cannot write its state ends all agents, so these files should not be able to fill that disk. The paths here are only examples.

3. Add to the waker's config: `streams` above the first session, and in the session's part `stream = claude` with the arguments that make Claude Code print one line of JSON for each step:

   ```ini
   streams = /home/me/.local/state/harbormaster-streams

   [pc/alice]
   program = /usr/local/bin/claude
   arg = -p
   arg = --output-format
   arg = stream-json
   arg = --verbose
   arg = Your name on the board is in HARBORMASTER_WAKER_SESSION. Look at your tasks and pings on the board.
   stream = claude
   ```

   Then check it, and start the waker again:

   ```sh
   harbormaster-waker check waker.conf
   ```

4. Start the writer and the analyzer, each in its own terminal, or [as services](#as-services):

   ```sh
   harbormaster-atif-writer follow ~/.local/state/harbormaster-streams ~/.local/state/harbormaster-logs
   ```

   ```sh
   harbormaster-analyzer follow ~/.local/state/harbormaster-logs
   ```

Both look once a second and run until you end them. You may end either at any time, with Ctrl-C or `kill`, and start it again: it carries on from what is on the disk. For a run whose log has not ended, the writer reads the raw output again from its start and adds what the log does not have yet.

**Run only one of each.** A second one with the same logs folder is refused, but nothing stops a second writer on the same streams folder with another logs folder.

If you pipe what the analyzer prints into another program, that program has to keep reading: once the pipe to it is full, the analyzer waits and follows no log.

## See the flags
The analyzer prints one line for each new flag, with the run, the event and a count, and with no command, path or text:

```json
{"flag":"repeat-failure","run":"pc_alice-…","event_id":"b1042","count":4}
```

Beside each log, in `flags.jsonl`, the same flag also has the name of the tool and the command, cut to 100 characters:

```sh
grep '"flag"' ~/.local/state/harbormaster-logs/*/flags.jsonl
```

A run's folder is `harbormaster-logs/<run>/`, with `log.atif-e.jsonl` and `flags.jsonl`. The last line of `flags.jsonl` is `{"done":true}` once the run has ended. Each kind of flag comes at most once for a run.

To check one log by hand, also one that another tool wrote:

```sh
harbormaster-analyzer check ~/.local/state/harbormaster-logs/RUN/log.atif-e.jsonl
```

It prints the flags and a line with the number of actions, failed ones, unknown ones and gaps. It exits with 0 without flags, 1 with flags and 2 if it cannot read the log.

To turn a saved Claude Code stream into a log without the waker (`LOG` must not be there yet):

```sh
harbormaster-atif-writer convert claude run.jsonl run.atif-e.jsonl
```

## What each flag means
An action **failed** if Claude Code marked its result as an error, and **succeeded** if the result has no such mark. An action without a result counts as neither. A command moved to the background counts when its task ends, and not at all if no end is seen. A background task that ends with status `stopped` counts as neither failed nor succeeded. Two shell commands are the same if their text is the same; other actions if their name and arguments are. The main agent and each subagent are counted apart.

| Flag | Raised when | False alarms and misses |
|---|---|---|
| `repeat-failure` | the same action failed 4 times, with no success of it and no file written or edited by a file tool in between | Fixes made through shell commands are not seen as file changes. Asking again for a service that is still starting. Commands that end with an error on purpose. |
| `fix-loop` | the same action failed 10 times with no success of it; file changes do not reset this | A long list of errors fixed one by one. |
| `log-incomplete` | the stream or the log was cut, the end of the run was not seen, 10 or more lines of the stream or of the log could not be read, one line of the log was too long or nested too deep, or the analyzer went over one of its own limits. Other flags may have missed something. | A run with very large outputs that went well. A waker that was killed while its agent finished normally. |

A failure hidden by `|| true` or by a pipe, such as `cargo test | tail`, counts as a success. A command worded a little differently each time counts as a different one.

## What cannot be seen
- Agents that a person runs in a terminal window.
- Files that a shell command changed. Only the command and its outcome show.
- What a subagent says. Usually only its tool calls and results are printed.
- Work handed to another machine. Only the call that started it shows.
- Everything after the limit of a stream or a log, or after a failed write of the stream.
- **An agent that means to hide.** It runs as the same user as these files and can print false lines or change them. The flags find accidents, not attackers.

The writer and `harbormaster-analyzer follow` check that a file is a plain one before they open it; `harbormaster-analyzer check` opens whatever you name. A program of the same user can still swap it in between.

## Limits
| What | Limit | Then |
|---|---|---|
| Stream of one run | 32 MiB | the rest is not kept; the agent goes on |
| All streams | 256 MiB and 100 folders | the oldest of runs that are over are removed; if none can be, the new run has no stream. At most eight runs keep one at once |
| Line of a stream | 8 MiB and 500,000 JSON values | counted as unreadable |
| Subagents of one run that get a log of their own | 256 | lines of further ones are counted as unknown |
| What the writer remembers of a run | 1,000 open calls, 1,000 calls of subagents, 1,000 background tasks | the oldest are forgotten |
| A file path or a name | 64 KiB | the middle is left out |
| Line of a log, when the analyzer reads it | 16 MiB and 100,000 JSON values | skipped, `log-incomplete` |
| Log of one run (not with `convert`) | 32 MiB | the rest is left out |
| Ended logs and their flags | 14 days, and 1 GiB together | the oldest are removed, each with its raw output |
| Raw output of an ended run | 14 days after its log last changed | removed; sooner as under **All streams** |
| What the analyzer remembers of a run | 1,000 failed actions, 1,000 unfinished ones, 1,000 background tasks | the oldest are forgotten, `log-incomplete` |

A run whose end was never written is ended as lost five minutes after the latest time it could have ended. A log that has not changed for two days counts as ended, but `follow` keeps the log of a run that it still follows. `follow` removes old logs and raw output when it starts and then once an hour. This removes old logs at once, and no raw output:

```sh
harbormaster-atif-writer clean ~/.local/state/harbormaster-logs
```

Logs of runs that are still going are not part of the 1 GiB. The limits are fixed in the programs.

## As services
Two systemd units for your own user. `~/.config/systemd/user/harbormaster-atif-writer.service`:

```ini
[Unit]
Description=harbormaster ATIF writer

[Service]
ExecStart=%h/.cargo/bin/harbormaster-atif-writer follow %h/.local/state/harbormaster-streams %h/.local/state/harbormaster-logs
Restart=on-failure
RestartSec=60

[Install]
WantedBy=default.target
```

`~/.config/systemd/user/harbormaster-analyzer.service`:

```ini
[Unit]
Description=harbormaster analyzer

[Service]
ExecStart=%h/.cargo/bin/harbormaster-analyzer follow %h/.local/state/harbormaster-logs
Restart=on-failure
RestartSec=60

[Install]
WantedBy=default.target
```

Check them, then turn them on. Without a login session, `systemd-analyze --user verify` needs `XDG_RUNTIME_DIR` set to a private folder, such as one that `mktemp -d` makes.

```sh
systemd-analyze --user verify ~/.config/systemd/user/harbormaster-atif-writer.service ~/.config/systemd/user/harbormaster-analyzer.service
systemctl --user daemon-reload
systemctl --user enable --now harbormaster-atif-writer harbormaster-analyzer
journalctl --user -u harbormaster-atif-writer -u harbormaster-analyzer
```

**Not run:** the units were only checked with `systemd-analyze --user verify`, never started, so the `systemctl` and `journalctl` commands here and below have not been tried. Nothing was tried with launchd. User units like these start without a login only after `loginctl enable-linger`. This was not tried through a reboot.

## Try it for a week
The counts 4 and 10 and the sizes above are first guesses, not measurements. Before you rely on a flag:

1. Run everything for a week.
2. Go through every flag by hand, with its log, before the log is 14 days old.
3. Write down for each whether it was right or wrong, and any loop that you saw and no flag did.
4. Set the limits from that. They are constants in the source (`crates/analyzer/src/rules.rs`, and for the writer `crates/atif-writer/src`), so changing one means building again.

## Stop and remove everything
1. If you made the services:

   ```sh
   systemctl --user disable --now harbormaster-atif-writer harbormaster-analyzer
   rm ~/.config/systemd/user/harbormaster-atif-writer.service ~/.config/systemd/user/harbormaster-analyzer.service
   systemctl --user daemon-reload
   ```

   Else end the two programs with Ctrl-C.

2. Take `streams` and every `stream = claude` out of the waker's config, and the arguments that you added for it, and start the waker again. Until then it goes on keeping raw streams.

3. Remove the programs, and the folders with all logs, flags and raw streams:

   ```sh
   cargo uninstall harbormaster-atif-writer harbormaster-analyzer
   rm -r ~/.local/state/harbormaster-streams ~/.local/state/harbormaster-logs
   ```

Claude Code's own transcripts are still there.
