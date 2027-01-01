# A Windows PC on a Linux server's board, through an SSH tunnel

The server stays on loopback. The PC runs `ssh`, which listens on the PC's own `127.0.0.1` and carries each connection to the server's `127.0.0.1`. `harbormaster-mcp` on the PC connects to that local end.

Do the sections in order. Real tasks come in section 4, after the trial has passed on the PC itself.

Without a list of [tokens](USAGE.md#tokens), and in every released version, whoever can reach the port can read and change the whole board. That includes every program and local user on the PC while the tunnel is up, and every local user on the server. Section 4 turns tokens on; **no release has them yet**.

## What has been run
On one Linux machine (OpenSSH 9.6p1, harbormaster built from commit `621eb90`), with an `sshd` started by an ordinary account on a high loopback port, throwaway keys in a temporary directory and throwaway servers on Turso files:

- the key line and the `Match` block of section 1, with that account's name in place of `tunnel`: a command, a shell, `sftp`, another port (`-L`, `-D`, `-W`), a reverse forward and a reverse Unix-socket forward were refused, and the server's port worked;
- the tunnel command of section 2, restarted by a shell loop;
- every step of [`scripts/tunnel_trial.py`](../scripts/tunnel_trial.py) through that tunnel, cutting the link by stopping `ssh` (`SIGSTOP`) and resuming it, by stopping and then killing it, and by killing it just before a call. Leases of 60 seconds. The PC's sleep was only imitated, by stopping `ssh` for 65 seconds. All steps passed, and `check` passed after a restart of the server. Then a note written twice, and later deleted from the database, each made `check` fail;
- the claim whose answer is lost: only by [`scripts/test_tunnel_trial.py`](../scripts/test_tunnel_trial.py), through its TCP relay on the same machine, not through `ssh`;
- keep-alive (with an earlier build, `aeebdd1`, as were the refusals above): with the server's side stopped, `ssh` gave up after 46 seconds; with `ssh` stopped, the server dropped the session after 117 seconds.

The script has changed since those runs: it names its sessions `trial/a` and `trial/b` and sends `created_by`, as `harbormaster-mcp` now requires ([ADR 0080](adr/0080-briefs-names-and-filters-in-the-mcp-tools.md)). With that change it has been run only by `scripts/test_tunnel_trial.py`, on one machine, not through `ssh`.

The token steps of section 4 have not been run through `ssh` or on Windows; their commands were run on one Linux machine, over loopback.

**Not run: anything on Windows.** No PowerShell command here, `tunnel.ps1`, the scheduled task, a Windows build of `harbormaster-mcp` or the trial script on Windows. Also not run: a system `sshd`, `sudo`, a separate `tunnel` user with a `nologin` shell, two machines, a real sleep, and sessions of Claude Code or any other MCP client (the script drives `harbormaster-mcp` itself). The test `sshd` needed `StrictModes no` and `UsePAM no`; leave your server's settings for both as they are. Refusal of a *local* Unix-socket forward is not proven: an `sshd` without root refused it whatever its settings.

## 1. Server side
You need a server set up as in [RUNBOOK.md](RUNBOOK.md) sections 1 and 2, but listening on loopback: `HARBORMASTER_ADDR=127.0.0.1:7878`, and `HARBORMASTER_ALLOW` either unset or including `127.0.0.1/32`. The trial uses a second server on port 7879, so the real one can wait until section 4. No port other than SSH's is opened on the machine.

Create a user for tunnels, with no password and no login shell:

```sh
sudo useradd --create-home --shell /usr/sbin/nologin tunnel
sudo install -d -o tunnel -g tunnel -m 700 /home/tunnel/.ssh
```

Put one line per PC in `/home/tunnel/.ssh/authorized_keys` (owned by `tunnel`, mode 600). The public key comes from the PC (section 2). **For the trial the line names port 7879**, so that this key cannot reach the real board yet:

```
restrict,port-forwarding,permitopen="127.0.0.1:7879",permitlisten="localhost:1",command="/bin/false" ssh-ed25519 AAAA... pc-name
```

`restrict` turns everything off, `port-forwarding` turns forwarding back on, `permitopen` limits it to one port, `permitlisten` leaves no usable reverse forward and `command` refuses a shell or a command. Neither `permitopen` nor `permitlisten` covers Unix sockets: in the run, this line alone let the PC's side make a socket on the server that reached another board. So also add `/etc/ssh/sshd_config.d/50-harbormaster-tunnel.conf` (where `sshd_config` includes that directory; otherwise put the block at the end of `sshd_config`):

```
Match User tunnel
    AuthenticationMethods publickey
    AllowTcpForwarding local
    AllowStreamLocalForwarding no
    AllowAgentForwarding no
    X11Forwarding no
    PermitTTY no
    ClientAliveInterval 30
    ClientAliveCountMax 3
```

Check before reloading, and keep your own session open until a new login has worked. The service is `ssh` on Debian and Ubuntu, `sshd` elsewhere:

```sh
sudo sshd -t && sudo sshd -T -C user=tunnel,host=pc,addr=192.0.2.1 | grep -Ei 'allow(tcp|streamlocal)forwarding'
sudo systemctl reload ssh
```

If `sshd_config` has `AllowUsers` or `AllowGroups`, add `tunnel` to it. Note the server's host key fingerprint, to compare on the PC:

```sh
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

## 2. The PC
All commands are for PowerShell. `SERVER` is the server's name or address.

### Check what is there
```powershell
Get-Command ssh, ssh-keygen, harbormaster-mcp, py
ssh -V
```

Each name that is not found is something to install.

### Installing: the owner of the PC decides
> **Nothing in this box happens without the owner's yes.** Each item changes the PC.
>
> - **OpenSSH client**, a Windows feature, from an administrator PowerShell ([Microsoft's page](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_install_firstuse)): `Add-WindowsCapability -Online -Name OpenSSH.Client~~~~0.0.1.0`. The server feature is not needed.
> - **`harbormaster-mcp`**, built from source: [Rust](https://rustup.rs) 1.95 or newer with the Visual Studio C++ build tools, then `cargo install --locked --git https://github.com/oakprow-labs/harbormaster --rev COMMIT harbormaster-mcp`, with the same commit as the server. For a server that is the released version, `cargo install --locked harbormaster-mcp@0.2.0-alpha.2` does. **It has not been run on a Windows PC yet**; an optional CI job builds and tests it on Windows ([ADR 0061](adr/0061-windows.md)). If it does not build, stop here. For tokens, add the package `harbormaster` to the same command: it makes the PC's token. It needs more to build on Windows ([WINDOWS.md](WINDOWS.md#1-microsofts-c-tools)).
> - **Python 3**, for the trial script only ([python.org](https://www.python.org/downloads/windows/)).

### Make a key
```powershell
New-Item -ItemType Directory -Force "$env:USERPROFILE\.ssh"
ssh-keygen -t ed25519 -f "$env:USERPROFILE\.ssh\harbormaster_tunnel" -C pc-name
Get-Content "$env:USERPROFILE\.ssh\harbormaster_tunnel.pub"
```

The last line is what goes into `authorized_keys` on the server. The private key never leaves the PC.

The owner chooses the passphrase. Without one, the tunnel restarts by itself, and a copy of the file is enough to use the board (and only the board: see the key line). With one, unattended restarts need the `ssh-agent` service, which is [off by default](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_keymanagement) and needs an administrator to enable.

### Accept the server's key, once
```powershell
ssh -i "$env:USERPROFILE\.ssh\harbormaster_tunnel" -o IdentitiesOnly=yes -o HostKeyAlgorithms=ssh-ed25519 -N tunnel@SERVER
```

Answer `yes` only if the fingerprint shown is the one from section 1. Then the command sits there with no output, which is right. Stop it with Ctrl+C.

### The tunnel, kept running
Make the folder:

```powershell
New-Item -ItemType Directory -Force "$env:USERPROFILE\harbormaster"
```

Save this in it as `tunnel.ps1`:

```powershell
param([Parameter(Mandatory)][string]$Server, [int]$Port = 7878)
$key = "$env:USERPROFILE\.ssh\harbormaster_tunnel"
while ($true) {
    ssh -N -T -i $key -o IdentitiesOnly=yes -o BatchMode=yes -o ExitOnForwardFailure=yes `
        -o ConnectTimeout=10 -o ServerAliveInterval=15 -o ServerAliveCountMax=3 `
        -L "127.0.0.1:${Port}:127.0.0.1:${Port}" "tunnel@$Server"
    Write-Host "$(Get-Date -Format T) tunnel ended ($LASTEXITCODE), again in 5 s"
    Start-Sleep -Seconds 5
}
```

- `ServerAliveInterval` and `ServerAliveCountMax` make `ssh` give up on a link that carries nothing but has not closed, after about 45 seconds. The loop then starts it again.
- Keep the `127.0.0.1:` in front of the port. Without it `ssh` also listens on `::1`, and if another program already holds the port on `127.0.0.1` (a board of the PC's own, say), `ssh` carries on and `harbormaster-mcp` talks to that program. With it, `ssh` stops with "Address already in use".

For the trial, run it in a window you can watch:

```powershell
powershell -ExecutionPolicy Bypass -File "$env:USERPROFILE\harbormaster\tunnel.ps1" -Server SERVER -Port 7879
```

Starting it at each sign-in is a lasting change to the PC, so it is **the owner's decision**, best taken after the trial. It may need an administrator:

```powershell
$run = "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$env:USERPROFILE\harbormaster\tunnel.ps1`" -Server SERVER"
Register-ScheduledTask -TaskName harbormaster-tunnel `
    -Action (New-ScheduledTaskAction -Execute powershell.exe -Argument $run) `
    -Trigger (New-ScheduledTaskTrigger -AtLogOn -User "$env:USERDOMAIN\$env:USERNAME") `
    -Settings (New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries)
Start-ScheduledTask harbormaster-tunnel
```

To find the tunnel's `ssh` process, and only that one:

```powershell
Get-CimInstance Win32_Process -Filter "Name='ssh.exe'" | Where-Object CommandLine -like '*harbormaster_tunnel*'
```

### The MCP client
For Claude Code, in the project's `.mcp.json`; for other programs, see [CLIENTS.md](CLIENTS.md). For the trial the port is 7879:

```json
{"mcpServers": {"harbormaster": {"command": "harbormaster-mcp", "args": ["127.0.0.1:7879"]}}}
```

Copy `skills/harbormaster/SKILL.md` to `.claude\skills\harbormaster\`, or to `.agents\skills\harbormaster\` for other programs. Restart the program after changing its file.

### Where the commands are documented
- OpenSSH: [`ssh`](https://man.openbsd.org/ssh.1), [its `-o` options](https://man.openbsd.org/ssh_config.5), [`ssh-keygen`](https://man.openbsd.org/ssh-keygen.1); Microsoft on [installing it](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_install_firstuse) and on [keys and `ssh-agent`](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_keymanagement).
- PowerShell: [`Get-Command`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/get-command), [`New-Item`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.management/new-item), [`Get-Content`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.management/get-content), [`Write-Host`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.utility/write-host), [`Get-Date`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.utility/get-date), [`Start-Sleep`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.utility/start-sleep), [`powershell.exe` options](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_powershell_exe?view=powershell-5.1), [execution policies](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_execution_policies).
- Scheduled task: [`Register-`](https://learn.microsoft.com/en-us/powershell/module/scheduledtasks/register-scheduledtask), [`Start-`](https://learn.microsoft.com/en-us/powershell/module/scheduledtasks/start-scheduledtask), [`Stop-`](https://learn.microsoft.com/en-us/powershell/module/scheduledtasks/stop-scheduledtask) and [`Unregister-ScheduledTask`](https://learn.microsoft.com/en-us/powershell/module/scheduledtasks/unregister-scheduledtask), its [action](https://learn.microsoft.com/en-us/powershell/module/scheduledtasks/new-scheduledtaskaction), [trigger](https://learn.microsoft.com/en-us/powershell/module/scheduledtasks/new-scheduledtasktrigger) and [settings](https://learn.microsoft.com/en-us/powershell/module/scheduledtasks/new-scheduledtasksettingsset); [no time limit](https://learn.microsoft.com/en-us/windows/win32/taskschd/tasksettings-executiontimelimit).
- Processes: [`Get-CimInstance`](https://learn.microsoft.com/en-us/powershell/module/cimcmdlets/get-ciminstance) of [`Win32_Process`](https://learn.microsoft.com/en-us/windows/win32/cimwin32prov/win32-process), [`Where-Object`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/where-object), [`Stop-Process`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.management/stop-process).

## 3. The trial, on a throwaway board
On the server, under your own account, start a second server with its own port and database, and leave it running:

```sh
mkdir -p ~/tunnel-trial
harbormaster turso://$HOME/tunnel-trial/trial.db 127.0.0.1:7879
```

It has its own Turso file, so it does not touch the real server's database, its lock ([ADR 0058](adr/0058-one-server-per-postgres-database.md)) or its schema number ([ADR 0059](adr/0059-schema-number.md)).

On the PC, with the tunnel up on 7879, in a checkout of this repository at the same commit (the tag `v0.2.0-alpha.2` for the released version):

```powershell
py -3 scripts\tunnel_trial.py --addr 127.0.0.1:7879 STEP
```

The script runs two sessions (`trial/a`, `trial/b`), each its own `harbormaster-mcp`. It writes every call and its answer to `tunnel-trial.jsonl`, then checks the board: each acknowledged write is there (a renewed claim that is still held ends no earlier than the last renewal said), and no note is there twice. A write that got no answer may be there or not. It prints `PASS` or `FAIL` and exits non-zero on a failure. It refuses a board holding any task it did not make. Do not point it at a real board: what it writes stays.

`check` reads every run in `tunnel-trial.jsonl`. If the trial server's database is new and the file is left from an earlier one, rename or delete the file first, or `check` reports the old writes as lost.

**The trial passes only if every row below passes.** After a `FAIL`, do not go on to section 4.

| Step | What to do | What should be seen | Pass or fail |
|---|---|---|---|
| `basic` | Nothing: it creates, claims, renews, notes, finishes and hands a task over. | No prompt. The second session's claim is refused while the first holds the task; after the release it finds the handoff note, claims and finishes; the first can no longer finish it. | `PASS basic` |
| `cut-claim` `cut-note` `cut-finish`, **suspend and resume** | At "Cut the link", suspend the tunnel's `ssh.exe`: Resource Monitor (`resmon`, may ask for an administrator), CPU tab, right-click, Suspend Process. Press Enter, wait about 30 s for "Restore the link", then Resume Process and press Enter. | The call ends with "did not answer ... within 30s". The script reads the board and either leaves the write alone or repeats it. In the Linux run the claim had not arrived, and the note and the finish had. | `PASS` for each step |
| The same three, **suspend and end** | As above, but at "Restore the link" end the suspended process (`Stop-Process -Id ID -Force`). | The same message. The loop starts `ssh` again, a few "not back yet" lines follow, and the write is repeated because it never arrived. | `PASS` for each step |
| The same three, **network off** | At "Cut the link", switch Wi-Fi off or unplug; at "Restore", back on. | The same message, or "closed the connection". Either outcome for the write is fine. | `PASS` for each step |
| `killed` | Nothing. The first session claims a task for 120 s and its process is killed. | The second session is refused, waits, and takes the task over after about 2 minutes. A new `trial/a` with the old version can neither finish nor note. | `PASS killed` |
| `sleep` | At the prompt, put the PC to sleep (Start, Power, Sleep) for 3 minutes or more, wake it and press Enter. | The task with the 120 s lease can no longer be finished by its old holder and is taken over; the task with the long lease is finished by its holder. Note the "board answered ... later" time. | `PASS sleep`, and the board answers within 2 minutes of waking |
| `check` | Stop the trial server with Ctrl+C, start it again with the same command, then run `check`. | Every recorded write is still as acknowledged. | `PASS check` |

A step that says "the cut did not take" tried nothing: the call was answered, so cut harder and run it again.

A claim that reaches the board while its answer is lost is the awkward case: nobody holds its `version`, and it waits for its lease. A cut link rarely lands there, because `task_claim` reads the task first. `scripts/test_tunnel_trial.py` forces it.

Then once with real sessions, because the script is not an agent: open two, ask the first to create a task titled `trial by hand`, claim it for 120 seconds as `pc/session-a` and write a handoff note; close its window; ask the second to claim the task as `pc/session-b`. It should be refused, with the holder's name and the time, and succeed after that time.

Afterwards stop the tunnel and the trial server, and delete `~/tunnel-trial` on the server.

## 4. Real tasks
Only after section 3 passed on the PC.

### Switch
1. On the server, check that the real server (section 1) is running: `harbormaster list-repos 127.0.0.1:7878` exits 0. If it has a list of tokens already, set `HARBORMASTER_TOKEN_FILE` for the command. A released version has no `list-repos` and no tokens: there, `printf '{"op":"count_notes"}\n' | timeout 2 nc 127.0.0.1 7878` replies with a count.
2. In `authorized_keys`, change the PC's line to `permitopen="127.0.0.1:7878"`. It applies to new connections, so stop the trial's tunnel.
3. If the PC has a board of its own: two boards cannot be merged. List its open tasks (`task_list`), create them again on the server's board by hand, stop the PC's server and keep its database file.
4. Start `tunnel.ps1` without `-Port` (or register the scheduled task).
5. Change the port in `.mcp.json`, or in your program's own file, to 7878 and restart the program.
6. Ask a session to list tasks: it should show the server's tasks.

### Turn tokens on
Do this once the server and the PC both run a version with tokens, and the board works as above.

1. On the server, make tokens for its own sessions and backup ([RUNBOOK.md](RUNBOOK.md), section 2).
2. On the PC, make its token. Your user folder is what keeps others from reading the file:

   ```powershell
   harbormaster new-token pc "$env:USERPROFILE\harbormaster\token"
   ```
3. Give each program its file: in `.mcp.json`, beside `args`, `"env": {"HARBORMASTER_TOKEN_FILE": "C:\\Users\\me\\harbormaster\\token"}`. Restart the programs. The sessions' names must begin with `pc/`.
4. Finish or release claims under other names ([USAGE.md](USAGE.md#turn-tokens-on)).
5. On the server, put the printed lines in `HARBORMASTER_TOKENS` and restart it.

The order keeps the sessions working: until step 5 the server takes them with or without a token.

To see the board in a browser as well, the PC's key needs a second `permitopen`: [DASHBOARD.md](DASHBOARD.md), section 3.

### Go back
1. Finish or release every claim the PC's sessions hold.
2. Create whatever is still open on the other board by hand. Tasks and notes stay on the server.
3. Put the old entry back in `.mcp.json`, or in your program's own file (or remove it), and restart the program.
4. On the PC: `Stop-ScheduledTask harbormaster-tunnel; Unregister-ScheduledTask harbormaster-tunnel -Confirm:$false`, then end the tunnel's `ssh.exe` (found as in section 2).
5. To shut the PC out, remove its line from `authorized_keys`, then `sudo pkill -u tunnel`, which ends the open connections of every PC. Take its line out of `HARBORMASTER_TOKENS` too, and restart the server.

## 5. When something fails
### A call failed
A tunnel that drops fails the call at once; one that hangs fails it after 30 seconds. The next call connects again by itself. The first call after a dropped link can fail even when the tunnel is back.

**A write that got no usable answer (cut, silent, or a reply that could not be read) may have gone through. Look before repeating it:**

| Call | Look with | If it is there |
|---|---|---|
| `task_create` | `task_list`, by title | use its id |
| `note_add` | `note_search` | do not write it again |
| `task_claim` | `task_get` | do not work on it, even under your name: nobody got the `version`. Claim again after `lease_until` |
| `task_renew` | `task_get` | a later `lease_until` means it worked |
| `task_done`, `task_fail`, `task_release` | `task_get` | the state shows it |
| `task_assign` | `task_get` | the `assignee` shows it. Repeating it with the same `expected_version` is safe: it cannot take effect twice |
| `task_cancel` | `task_get` | the state `cancelled` shows it. Repeating it with the same `expected_version` is safe: it cannot take effect twice |
| `task_reopen` | `task_get` | a `version` higher than the `expected_version` you sent shows that it was reopened, even if it is `failed` or `cancelled` again by now. Repeating it with the same `expected_version` is safe: it cannot take effect twice |
| `task_unblock` | `task_get` | the blocker is gone from `blocked_by`. Repeating it is safe: it answers `removed` false |

After the link is back, wait a little and look again before repeating a `task_create` or a `note_add`: a write the old connection still carried can land after your first look, and repeating it stores it twice. A `task_create` that you gave an `id` of your own is different: repeat it with the same arguments, and no second task is made ([USAGE.md](USAGE.md)).

A claim lasts 900 seconds unless you ask for more, and the time runs while the PC sleeps or is cut off. Once it has ended, the old holder can no longer finish: claim the task again.

### The message says
| Message | Likely cause | Do |
|---|---|---|
| "cannot reach harbormaster" | the tunnel is not running | look at the tunnel's window, or start it |
| "this server needs a token", "did not accept the token" | the variable is not set, or the token's line is not in the server's list | see [Tokens](USAGE.md#tokens) |
| "closed the connection", "io:", "protocol:", or "the reply is over the limit" | the link broke, the tunnel is up and the server is down, or the reply was cut or not what was expected | look at the board as above; on the server, `systemctl status harbormaster`, and `journalctl -u harbormaster` for why it stopped (another server holds the database, or a newer schema: [RUNBOOK.md](RUNBOOK.md)) |
| "did not answer ... within 30s" | the link is hanging | wait: `ssh` gives up after about 45 s and restarts |
| "must not contain U+0000", or "must be at most 1024 bytes" | the server refused the text ([ADR 0060](adr/0060-refusal-codes-and-portable-text.md)) and wrote nothing | change the text; sending it again will not help |
| `Permission denied (publickey)` | wrong key or line, wrong owner or mode on the server, `AllowUsers` | `sudo journalctl -u ssh` on the server names the reason |
| `administratively prohibited` | the port in `-L` is not the one in `permitopen` | make them match |
| `Address already in use` | another program, or a second tunnel, holds the port on the PC | stop it |
| `REMOTE HOST IDENTIFICATION HAS CHANGED` | the server was rebuilt, or something is between you | stop; compare the fingerprint over another route before removing anything from `known_hosts` |
| `UNPROTECTED PRIVATE KEY FILE` | other accounts can read the key | give only your account access to the file |

The scheduled task runs hidden. To see why it fails, stop it and run `tunnel.ps1` in a window.

### A trial step failed
Stay on the old setup. Keep `tunnel-trial.jsonl`, the script's output, the tunnel window's lines and the trial server's output; they show which call, what it was told and when.
