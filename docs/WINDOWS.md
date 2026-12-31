# Running harbormaster on a Windows PC

One PC, its own board, sessions on the same PC. To use the board of another machine, see [TUNNEL.md](TUNNEL.md).

## What has been tried
**Nobody has followed this page on a PC yet.** "CI" below is a [job on a Windows machine of GitHub's](../.github/workflows/windows.yml), with the built-in database (Turso) only. It is optional: a failure there does not stop a change ([ADR 0061](adr/0061-windows.md)).

| Part of this page | Tried |
|---|---|
| The build | CI builds the server with the same three Visual Studio parts, but [its machine](https://github.com/actions/runner-images/blob/win25-vs2026/20261213.340/images/windows/Windows2025-VS2026-Readme.md) has much more installed. That the three are enough is read from the build scripts, not tried. `cargo install` itself was not run on Windows |
| The ready-made programs | no: no release has them yet, and the workflow that builds them has not run |
| The checksum of `rustup-init.exe` | compared with the file on 2026-12-23, on Linux |
| The commands that start the server | CI runs them as they stand here, with another folder and port |
| Paths: both kinds of slash, a space, a letter such as `ë`, and the refused form | CI |
| Ctrl+C and Ctrl+Break on a running server | CI |
| Ctrl+Break while the database is being opened | CI, with a Postgres address that does not answer. A slow Turso file was tried on Linux only, with the signals that stop a server there |
| A second server on the same file is refused | CI |
| A server killed during writes keeps every write it confirmed | CI |
| A server killed while it makes a new `?mvcc` database can start again | CI |
| Closing the window, signing out, restarting Windows, a power cut, sleep | no |
| `harbormaster-mcp` | CI, but not with Claude Code |
| The `backup` and `restore` lines under "Back up" | CI runs the two commands, but not these lines |
| Copying the files as a backup | not on Windows |
| The messages under "When something fails" | CI, except the ones about `aegis`, the port and hard links, which nobody has seen there |

## Install
For an x64 PC. All commands are for PowerShell.

If the [release page](https://github.com/oakprow-labs/harbormaster/releases) of the version you want has a file that ends in `-x86_64-windows.zip`, you need nothing else. Download it and its `.sha256` file, compare the two checksums, and unpack it:

```powershell
(Get-FileHash .\harbormaster-VERSION-x86_64-windows.zip -Algorithm SHA256).Hash -eq (-split (Get-Content .\harbormaster-VERSION-x86_64-windows.zip.sha256))[0]
Expand-Archive .\harbormaster-VERSION-x86_64-windows.zip .
```

Go on only if the first line says `True`. The programs are not signed, so Windows may warn about them. Start them from the unpacked folder as `.\harbormaster.exe` where this page says `harbormaster`, and give your sessions the full path of `harbormaster-mcp.exe`.

Otherwise you build it: install these yourself, in this order.

### 1. Microsoft's C++ tools
Download [Build Tools for Visual Studio](https://aka.ms/vs/stable/vs_BuildTools.exe) (Microsoft's link, from its [downloads page](https://visualstudio.microsoft.com/downloads/); on 2026-12-23 it gave the 2026 version). Microsoft gives no checksum for it, so look at its signature first. In the folder it is in:

```powershell
Get-AuthenticodeSignature .\vs_BuildTools.exe | Format-List Status, SignerCertificate
```

Go on only if the status is `Valid` and the signer is Microsoft Corporation:

```powershell
.\vs_BuildTools.exe --add Microsoft.VisualStudio.Component.VC.Tools.x86.x64 --add Microsoft.VisualStudio.Component.VC.Llvm.Clang --add Microsoft.VisualStudio.Component.Windows11SDK.26100
```

- This opens the installer with three parts chosen: the C++ compiler, "C++ Clang Compiler for Windows" and the Windows SDK. **The Clang part is easy to miss and the server needs it:** `aegis`, a library that Turso uses, is built with `clang-cl` only ([ADR 0077](adr/0077-stop-while-starting-and-windows-tools.md)). `harbormaster-mcp` alone does not need it.
- The licence is Microsoft's, and we have not checked it for your use. The [rustup book](https://rust-lang.github.io/rustup/installation/windows-msvc.html) says that Build Tools needs a Visual Studio licence you already have, and that Visual Studio Community is free for individuals, academic and open source use, "but not for other uses, such as in proprietary enterprise software". Ask Microsoft or your organisation which edition is right for you. Community has the same three parts.

### 2. Rust, 1.95 or newer
```powershell
Invoke-WebRequest https://static.rust-lang.org/rustup/archive/1.29.4/x86_64-pc-windows-msvc/rustup-init.exe -OutFile rustup-init.exe
(Get-FileHash .\rustup-init.exe -Algorithm SHA256).Hash -eq '0dc87b5146cae6cc2f7dd73ba0c44d5937cdbb50b3937d6a5bb3b9a8f303876b'
```

Run `.\rustup-init.exe` only if that says `True`, and accept its defaults. The checksum is the one the Rust project gives for [version 1.29.4](https://static.rust-lang.org/rustup/archive/1.29.4/x86_64-pc-windows-msvc/rustup-init.exe.sha256); other versions are in the [rustup book](https://rust-lang.github.io/rustup/installation/other.html). Then open a new PowerShell window, so that it finds `cargo`.

### 3. harbormaster
The released version:

```powershell
cargo install --locked harbormaster@0.2.0-alpha.2 harbormaster-mcp@0.2.0-alpha.2
```

Or a commit of this repository that you have chosen:

```powershell
cargo install --locked --git https://github.com/oakprow-labs/harbormaster --rev COMMIT harbormaster harbormaster-mcp
```

`0.2.0-alpha.1` is too old for this page: it has no `harbormaster backup` and does not stop cleanly on Ctrl+Break.

To upgrade, stop the server and close the sessions that use `harbormaster-mcp` first: Windows does not replace a program that is running.

## Start the server
In an ordinary terminal window. The server does not create the folder, so make it first:

```powershell
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\harbormaster"
harbormaster "turso://$env:LOCALAPPDATA\harbormaster\crew.db" 127.0.0.1:7878
```

It is ready when it says `harbormaster listening on 127.0.0.1:7878`.

- Write the path straight after `turso://`, with either kind of slash: `turso://C:\path\crew.db` or `turso://C:/path/crew.db`. `turso:///C:/path` is refused.
- Put quotes around the address, and write a space as a space, not as `%20`.
- Keep the database on a local disk: not in a synced folder (OneDrive and the like), on a network drive or in a WSL path.
- There is no Windows service. The server runs as long as its window does.

Add `harbormaster-mcp` and the skill to your sessions as [USAGE.md](USAGE.md) describes, with the address `127.0.0.1:7878`. Then ask a session to list the tasks: on a new board it finds none.

## Stop it
Press Ctrl+C or Ctrl+Break in its window: it finishes the writes in progress, checkpoints once and exits 0. Pressing it again meanwhile changes nothing. While the server is still opening its database, before it says `listening`, either key ends it at once, also with exit 0. The next start finishes what was cut off, on a new `?mvcc` database too ([ADR 0084](adr/0084-new-mvcc-database-under-another-name.md)).

Closing the window, signing out, shutting down or restarting is not a clean stop. It counts as a crash: the next start reads the log, and writes the server had confirmed should still be there.

## When something fails
| It says | Why | What to do |
|---|---|---|
| `failed to find tool "clang-cl.exe"`, while building `aegis` | the Clang part is missing | run the installer again (step 1) and add it |
| `cannot open ...: I/O error (open): entity not found` | the folder does not exist, or the path is not a Windows path: `/c/Users/...` from Git Bash, or `%LOCALAPPDATA%` typed in PowerShell | the message shows the path the server got. Make the folder, or correct the path |
| `a Windows path goes straight after the two slashes` | `turso:///C:/...` | use the form the message shows |
| `the hard link that gives a new MVCC database its name failed` | only with `?mvcc`: most likely the drive has no hard links, as is the case with exFAT | put the database on an NTFS drive |
| `a program was cut off while it made this database` | only with `?mvcc`: an older version was stopped during its first start | delete the files that the message names; they hold no notes or tasks |
| `File is locked by another process` | a server is already running on this file | use that one, or stop it |
| `(os error 10048)` | another program has the port | stop it, or choose another port here and in the sessions' settings |

## Sleep
A claim's lease counts the time the PC is asleep. A claim whose lease (900 seconds by default) ran out meanwhile can be taken by another session, and its holder has to claim again.

## Back up
The server keeps running. In another window:

```powershell
harbormaster backup 127.0.0.1:7878 "$env:LOCALAPPDATA\harbormaster\board-$(Get-Date -Format yyyy-MM-dd-HHmm).backup"
```

Copy the file to another disk. On Windows, who can read it depends on its folder, and it holds every note and brief. To restore it, stop the server with Ctrl+C, move `crew.db`, `crew.db-wal` and `crew.db-log` to a new folder, and run `harbormaster restore` with the file and the `turso://` address. [RUNBOOK.md](RUNBOOK.md), section 5, says how to check a backup and what a restore changes.

Without the command, stop the server with Ctrl+C, then copy `crew.db`, and `crew.db-wal` and `crew.db-log` if they exist. Do not copy them while it runs.
