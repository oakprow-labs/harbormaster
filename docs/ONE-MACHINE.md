# harbormaster on one machine

One Linux computer, one board, one port. The server runs as your own user, starts again after a reboot and is backed up every hour. For several machines, see [RUNBOOK.md](RUNBOOK.md).

| What | Where |
|---|---|
| Programs | `~/.local/bin/` |
| The board | `~/.local/share/harbormaster/crew.db` |
| Backups | `~/.local/share/harbormaster/backups/` |
| Address | `127.0.0.1:7878` |

This page is for the first release after `0.2.0-alpha.3`. Where `0.2.0-alpha.3` differs, it says so.

## What has been run
On 2027-01-01 the commands were run on one Linux x86-64 machine (systemd 255), in a new, empty home folder, with debug builds of the code before `0.2.0-alpha.3` was numbered and an archive packed there by the release script. **Not run:** the downloads, `gh attestation verify`, `cargo install`, every `systemctl`, `loginctl` and `journalctl` line, and Claude Code itself. The unit files were only checked with `systemd-analyze verify`. The programs that the units start were run by hand. No reboot was tried.

## 1. Install
The [release page](https://github.com/oakprow-labs/harbormaster/releases) has ready programs for Linux x86-64 with glibc 2.34 or newer, from `0.2.0-alpha.3` on. If the one you want is not there, build from a commit that you have chosen (Rust 1.95 or newer), and take `skills/harbormaster/SKILL.md` from the same commit:

```sh
cargo install --locked --git https://github.com/oakprow-labs/harbormaster --rev COMMIT --root ~/.local harbormaster harbormaster-mcp
```

With a release, set `V` to its version in place of `VERSION`:

```sh
V=VERSION
A=harbormaster-$V-x86_64-linux
mkdir -p ~/harbormaster-install && cd ~/harbormaster-install
curl -fLO https://github.com/oakprow-labs/harbormaster/releases/download/v$V/$A.tar.gz
curl -fLO https://github.com/oakprow-labs/harbormaster/releases/download/v$V/$A.tar.gz.sha256
sha256sum -c $A.tar.gz.sha256   # must say OK
gh attestation verify $A.tar.gz --repo oakprow-labs/harbormaster   # if you have gh
```

Then, in the same shell:

```sh
tar -xzf $A.tar.gz
mkdir -p ~/.local/bin
install -m 755 $A/harbormaster $A/harbormaster-mcp ~/.local/bin/
```

## 2. The server
```sh
mkdir -p -m 700 ~/.local/share/harbormaster
mkdir -p ~/.config/systemd/user
cat > ~/.config/systemd/user/harbormaster.service <<'EOF'
[Unit]
Description=harbormaster

[Service]
ExecStart=%h/.local/bin/harbormaster turso://%h/.local/share/harbormaster/crew.db 127.0.0.1:7878
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
EOF
systemd-analyze --user verify ~/.config/systemd/user/harbormaster.service
systemctl --user daemon-reload
systemctl --user enable --now harbormaster
loginctl enable-linger
journalctl --user -u harbormaster
```

`enable-linger` lets your services start at boot and keep running when you are logged out. Without it the server runs only while you are logged in.

The log says which board the server serves, before `listening on`. The first time it is `made a new, empty board in /home/you/.local/share/harbormaster/crew.db`. Later it must say `opened the board`, with that path. Keep the path absolute: a relative one names another board from another folder.

`0.2.0-alpha.3` logs only `listening on`: it does not name the board, and says nothing when it makes a new, empty one. With it, check the counts that the backup of step 4 prints.

There is no login yet: every user of this computer can reach the port and change the board.

## 3. Each project
In a project that has no `.mcp.json` yet:

```sh
cat > .mcp.json <<EOF
{"mcpServers": {"harbormaster": {"command": "$HOME/.local/bin/harbormaster-mcp", "args": ["127.0.0.1:7878"]}}}
EOF
```

If it has one, add the `harbormaster` entry by hand. The file holds the path of your home folder, so think before you commit it. [CLIENTS.md](CLIENTS.md) has other programs than Claude Code.

Copy the skill once, for all your projects, in the same shell as step 1 and back in its folder (`cd ~/harbormaster-install`):

```sh
mkdir -p ~/.claude/skills/harbormaster
cp $A/skills/harbormaster/SKILL.md ~/.claude/skills/harbormaster/
```

The archive of `0.2.0-alpha.3` has no skill file. For that release, take the file from its tag instead of the `cp` line:

```sh
curl -fL -o ~/.claude/skills/harbormaster/SKILL.md https://raw.githubusercontent.com/oakprow-labs/harbormaster/v0.2.0-alpha.3/skills/harbormaster/SKILL.md
```

If you built with `cargo install`, copy `skills/harbormaster/SKILL.md` of that commit there instead.

Agents do not always open a skill by themselves: [CLIENTS.md](CLIENTS.md#agentsmd) has lines to paste into the project's instructions.

## 4. Backups
This script takes a backup, reads it back into memory, compares the two counts, and then keeps the newest 48:

```sh
cat > ~/.local/bin/harbormaster-backup <<'EOF'
#!/bin/sh
set -eu
keep=48
hm="$HOME/.local/bin/harbormaster"
dir="$HOME/.local/share/harbormaster/backups"
mkdir -p -m 700 "$dir"
file="$dir/crew-$(date -u +%Y%m%d-%H%M%S).backup"

find "$dir" -name 'crew-*.backup.partial' -mtime +0 -exec rm -f -- {} +
tries=0
until made=$("$hm" backup 127.0.0.1:7878 "$file"); do
  tries=$((tries + 1))
  [ "$tries" -lt 6 ] || exit 1
  sleep 5
done
echo "$made"
made=${made#backed up }
made=${made%% to *}
if ! read=$("$hm" restore "$file" turso://:memory:) || [ "${read#restored }" != "$made" ]; then
  rm -f -- "$dir"/crew-*.backup.bad
  mv "$file" "$file.bad"
  echo "check failed, kept as $file.bad: $read" >&2
  exit 1
fi
echo "$read"

set -- "$dir"/crew-*.backup
while [ "$#" -gt "$keep" ]; do
  rm -- "$1"
  shift
done
EOF
chmod 755 ~/.local/bin/harbormaster-backup
~/.local/bin/harbormaster-backup
```

It says `backed up N tasks and M notes to ...` and then `restored N tasks and M notes`. Old backups go only after a new one has passed. Of the failed ones, only the newest stays, as `.bad`. A part left by a stopped backup goes after a day. If the server does not answer, as it may not right after a reboot, the script tries six times, five seconds apart. The timer runs it every hour:

```sh
cat > ~/.config/systemd/user/harbormaster-backup.service <<'EOF'
[Unit]
Description=back up the harbormaster board
After=harbormaster.service

[Service]
Type=oneshot
ExecStart=%h/.local/bin/harbormaster-backup
EOF
cat > ~/.config/systemd/user/harbormaster-backup.timer <<'EOF'
[Unit]
Description=back up the harbormaster board every hour

[Timer]
OnCalendar=hourly
Persistent=true

[Install]
WantedBy=timers.target
EOF
systemd-analyze --user verify ~/.config/systemd/user/harbormaster-backup.service ~/.config/systemd/user/harbormaster-backup.timer
systemctl --user daemon-reload
systemctl --user enable --now harbormaster-backup.timer
```

Look now and then with `systemctl --user list-timers` and `journalctl --user -u harbormaster-backup`: a failed backup tells nobody. These backups are on the same disk as the board, so copy them to another disk or machine too. Whoever can read one can read every note and brief.

### Restore
Stop your agent sessions. Choose a file in `backups/` for `NAME`. The backup is restored beside the board first, and the server is stopped only if that worked:

```sh
d=~/.local/share/harbormaster
old=$d/old-$(date +%F-%H%M%S)
mkdir -m 700 "$old" "$old/new" &&
~/.local/bin/harbormaster restore "$d/backups/NAME.backup" "turso://$old/new/crew.db" &&
systemctl --user stop harbormaster-backup.timer harbormaster &&
find "$d" -maxdepth 1 -name 'crew.db*' -exec mv -t "$old" {} + &&
mv "$old"/new/crew.db* "$d"/ && rmdir "$old/new" &&
systemctl --user start harbormaster harbormaster-backup.timer
```

The old board is then in the `old-` folder. If the restore fails, for example because the name is wrong, the board stays where it was and the server goes on. Each failed try leaves an `old-` folder with nothing in it but an empty `new/`, which you can delete. Correct the fault and paste the block again. If a later step fails, look at the message and at both folders before you start the server or restart the machine: a server that finds no `crew.db` makes a new, empty board.

[RUNBOOK.md](RUNBOOK.md#restore) says what a restore changes and what it refuses.

## 5. Upgrade
1. Read the release notes. Stop your agent sessions, so that no `harbormaster-mcp` is left running.
2. With the server still running, take a backup that the script will not remove. Set `V` to the new version in place of `VERSION`:

   ```sh
   V=VERSION
   ~/.local/bin/harbormaster backup 127.0.0.1:7878 ~/.local/share/harbormaster/before-$V.backup
   ```
3. `systemctl --user stop harbormaster-backup.timer harbormaster`
4. Do step 1 again with the new `V`, and copy the skill again (step 3).
5. `systemctl --user start harbormaster harbormaster-backup.timer`, then look at the log: the new version, `opened the board`, your path and your counts. `0.2.0-alpha.3` shows none of these: run `~/.local/bin/harbormaster-backup` and compare its counts with those of step 2.

An older server does not open a board whose schema is newer. To go back, install the old version and restore the backup of step 2. [RUNBOOK.md](RUNBOOK.md#6-upgrades) has the limits of older versions.

## macOS and Windows
- **macOS:** nothing on this page was tried there; there are no ready programs, and launchd would have to take the place of the systemd units.
- **Windows:** nothing on this page was tried there; [WINDOWS.md](WINDOWS.md) has its own steps and says what has been tried.
