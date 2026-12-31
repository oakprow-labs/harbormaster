import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

import smoke_binaries as sb

SERVER = """
import signal, sys, time
signal.signal(signal.SIGTERM, lambda *_: sys.exit(STATUS))
print("harbormaster listening on 127.0.0.1:1", file=sys.stderr, flush=True)
time.sleep(30)
"""

MCP = """
import json, sys
body = None
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    params = request.get("params", {})
    result = {}
    if params.get("name") == "note_add":
        body = params["arguments"]["body"]
    if params.get("name") == "note_search":
        result = {"content": [{"type": "text", "text": FOUND}], "isError": False}
    print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
"""


class Smoke(unittest.TestCase):
    def run_fakes(self, server=None, mcp=None):
        with tempfile.TemporaryDirectory() as tmp:
            for name, code in (
                ("harbormaster", server or SERVER.replace("STATUS", "0")),
                ("harbormaster-mcp", mcp or MCP.replace("FOUND", "body")),
            ):
                file = pathlib.Path(tmp) / name
                file.write_text(f"#!{sys.executable}\n{code}")
                file.chmod(0o755)
            sb.smoke(pathlib.Path(tmp), timeout=5)

    def test_passes_when_the_note_comes_back(self):
        self.run_fakes()

    def test_fails_when_the_note_does_not_come_back(self):
        with self.assertRaisesRegex(sb.Failed, "note"):
            self.run_fakes(mcp=MCP.replace("FOUND", '"nothing"'))

    def test_fails_when_the_server_ends_at_once(self):
        with self.assertRaisesRegex(sb.Failed, "did not start"):
            self.run_fakes(server="import sys; sys.exit(1)")

    def test_fails_when_the_server_stops_badly(self):
        with self.assertRaisesRegex(sb.Failed, "exit"):
            self.run_fakes(server=SERVER.replace("STATUS", "3"))

    def test_fails_when_the_mcp_server_does_not_answer(self):
        with self.assertRaisesRegex(sb.Failed, "answer"):
            self.run_fakes(mcp="import sys; sys.stdin.read()")

    def test_reads_utf_8_whatever_the_system_uses(self):
        odd = "sys.stdout.buffer.write('{}\\n'.format(json.dumps({'id': 9, 'note': '\u00eb'}, ensure_ascii=False)).encode())"
        with tempfile.TemporaryDirectory() as tmp:
            mcp = pathlib.Path(tmp) / "mcp"
            mcp.write_text(f"#!{sys.executable}\n{MCP.replace('FOUND', 'body')}\nsys.stdout.flush()\n{odd}\n",
                           encoding="utf-8")
            mcp.chmod(0o755)
            ascii_only = {**os.environ, "LC_ALL": "C", "PYTHONUTF8": "0", "PYTHONCOERCECLOCALE": "0"}
            code = "import pathlib, sys, smoke_binaries as sb; sb.ask_mcp(pathlib.Path(sys.argv[1]), '-', 5)"
            done = subprocess.run([sys.executable, "-c", code, mcp], cwd=pathlib.Path(sb.__file__).parent,
                                  env=ascii_only, capture_output=True, text=True)
        self.assertEqual((done.returncode, done.stderr), (0, ""))

    def test_windows_programs_end_in_exe(self):
        folder = pathlib.Path("/x")
        server, mcp = sb.programs(folder, windows=True)
        self.assertEqual(server, folder / "harbormaster.exe")
        self.assertEqual(mcp, folder / "harbormaster-mcp.exe")
        server, mcp = sb.programs(folder, windows=False)
        self.assertEqual(server, folder / "harbormaster")
        self.assertEqual(mcp, folder / "harbormaster-mcp")


if __name__ == "__main__":
    unittest.main()
