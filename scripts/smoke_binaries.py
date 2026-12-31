#!/usr/bin/env python3
"""Starts the built server and MCP server once and passes a note through both."""

import json
import pathlib
import queue
import re
import signal
import subprocess
import sys
import tempfile
import threading

BODY = "smoke test note"
IS_WINDOWS = sys.platform == "win32"


class Failed(Exception):
    pass


def programs(bin_dir, windows=None):
    if windows is None:
        windows = IS_WINDOWS
    suffix = ".exe" if windows else ""
    return bin_dir / f"harbormaster{suffix}", bin_dir / f"harbormaster-mcp{suffix}"


def listening_address(server, timeout):
    lines = queue.Queue()

    def read():
        for line in server.stderr:
            lines.put(line)
        lines.put(None)

    threading.Thread(target=read, daemon=True).start()
    seen = []
    while True:
        try:
            line = lines.get(timeout=timeout)
        except queue.Empty:
            line = None
        if line is None:
            raise Failed(f"the server did not start: {''.join(seen).strip()}")
        seen.append(line)
        found = re.search(r"listening on (\S+)", line)
        if found:
            return found.group(1)


def ask_mcp(program, address, timeout):
    """Adds a note and searches for it in one MCP session."""

    def call(key, name, arguments):
        return {"jsonrpc": "2.0", "id": key, "method": "tools/call",
                "params": {"name": name, "arguments": arguments}}

    requests = [
        {"jsonrpc": "2.0", "id": 0, "method": "initialize",
         "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "smoke", "version": "1"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        call(1, "note_add", {"author": "smoke/test", "kind": "observation", "body": BODY}),
        call(2, "note_search", {"keyword": "smoke"}),
    ]
    text = "".join(json.dumps(r) + "\n" for r in requests)
    try:
        done = subprocess.run([program, address], input=text, capture_output=True, encoding="utf-8",
                              timeout=timeout)
    except subprocess.TimeoutExpired:
        raise Failed("harbormaster-mcp did not answer in time") from None
    replies = {r.get("id"): r for r in map(json.loads, done.stdout.splitlines())}
    for key in (0, 1, 2):
        reply = replies.get(key)
        if reply is None:
            raise Failed(f"no answer to request {key}: {done.stderr.strip()}")
        if "error" in reply or reply["result"].get("isError"):
            raise Failed(f"request {key} was refused: {json.dumps(reply)}")
    if BODY not in json.dumps(replies[2]["result"]):
        raise Failed(f"the note did not come back: {json.dumps(replies[2])}")


def smoke(bin_dir, timeout=60):
    server_program, mcp_program = programs(bin_dir)
    with tempfile.TemporaryDirectory() as tmp:
        database = pathlib.Path(tmp) / "smoke.db"
        command = [server_program, f"turso://{database}", "127.0.0.1:0"]
        flags = subprocess.CREATE_NEW_PROCESS_GROUP if IS_WINDOWS else 0
        with subprocess.Popen(command, stderr=subprocess.PIPE, encoding="utf-8", creationflags=flags) as server:
            try:
                address = listening_address(server, timeout)
                ask_mcp(mcp_program, address, timeout)
                if IS_WINDOWS:
                    server.send_signal(signal.CTRL_BREAK_EVENT)
                    stopped = "CTRL_BREAK_EVENT"
                else:
                    server.send_signal(signal.SIGTERM)
                    stopped = "SIGTERM"
                try:
                    status = server.wait(timeout)
                except subprocess.TimeoutExpired:
                    raise Failed(f"the server did not exit after {stopped}") from None
                if status != 0:
                    raise Failed(f"the server ended with exit status {status}")
            finally:
                server.kill()


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: smoke_binaries.py <folder with the two programs>")
    try:
        smoke(pathlib.Path(sys.argv[1]).resolve())
    except Failed as error:
        sys.exit(f"smoke_binaries: {error}")
    print("smoke test passed")


if __name__ == "__main__":
    main()
