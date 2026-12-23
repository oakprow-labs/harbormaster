# Running harbormaster on a Windows PC

One PC, its own board, sessions on the same PC.

**Not run yet:** nothing on this page has been tried on a Windows PC. An optional CI job builds and tests on Windows ([ADR 0061](adr/0061-windows.md)).

## Install
You need Rust 1.95 or newer with the MSVC toolchain, and the Visual Studio C++ build tools with a Windows SDK (the Rust installer points you to them). Install from a commit of this repository that you have chosen:

```powershell
cargo install --locked --git https://github.com/oakprow-labs/harbormaster --rev COMMIT harbormaster harbormaster-mcp
```

To upgrade, stop the server and close the sessions that use `harbormaster-mcp` first: Windows does not replace a program that is running.

## Start the server
In an ordinary terminal window (PowerShell here). The server does not create the folder, so make it first:

```powershell
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\harbormaster"
harbormaster "turso://$env:LOCALAPPDATA\harbormaster\crew.db" 127.0.0.1:7878
```

- Write the path straight after `turso://`, with either kind of slash: `turso://C:\path\crew.db` or `turso://C:/path/crew.db`. `turso:///C:/path` is refused.
- Keep the database on a local disk: not in a synced folder (OneDrive and the like), on a network drive or in a WSL path.
- There is no Windows service. The server runs as long as its window does.

Add `harbormaster-mcp` and the skill to your sessions as [USAGE.md](USAGE.md) describes, with the address `127.0.0.1:7878`.

## Stop it
Press Ctrl+C or Ctrl+Break in its window: it finishes the writes in progress, checkpoints once and exits 0. Pressing it again meanwhile changes nothing.

Closing the window, signing out, shutting down or restarting is not a clean stop. It counts as a crash: the next start reads the log, and writes the server had confirmed should still be there.

## Sleep
A claim's lease counts the time the PC is asleep. A claim whose lease (900 seconds by default) ran out meanwhile can be taken by another session, and its holder has to claim again.

## Back up
The server keeps running. In another window:

```powershell
harbormaster backup 127.0.0.1:7878 "$env:LOCALAPPDATA\harbormaster\board-$(Get-Date -Format yyyy-MM-dd-HHmm).backup"
```

Copy the file to another disk. On Windows, who can read it depends on its folder, and it holds every note and brief. To restore it, stop the server with Ctrl+C, move `crew.db`, `crew.db-wal` and `crew.db-log` to a new folder, and run `harbormaster restore` with the file and the `turso://` address. [RUNBOOK.md](RUNBOOK.md), section 5, says how to check a backup and what a restore changes.

Without the command, stop the server with Ctrl+C, then copy `crew.db`, and `crew.db-wal` and `crew.db-log` if they exist. Do not copy them while it runs.
