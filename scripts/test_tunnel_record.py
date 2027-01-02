import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

import tunnel_trial as tt
from test_tunnel_trial import NOTE, FakeSession, Scripted, entry

GOOD = json.dumps(entry("note_add", NOTE, reply={"id": "n1"}))


class RecordCheck(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.record_path = Path(self.dir.name, "rec.jsonl")

    def check(self):
        def session(mcp, addr, name, record):
            return FakeSession(Scripted(), name, record)

        argv = ["tunnel_trial.py", "--addr", "addr", "--record", str(self.record_path), "check"]
        out = io.StringIO()
        with mock.patch.object(tt, "Session", session), mock.patch("sys.argv", argv), redirect_stdout(out):
            code = tt.main()
        return code, out.getvalue()

    def assert_record_failure(self, line=None):
        code, out = self.check()
        self.assertEqual(code, 1)
        lines = out.rstrip().splitlines()
        self.assertEqual(lines[-1], "FAIL check", out)
        self.assertIn(str(self.record_path), lines[-2], out)
        if line is not None:
            self.assertIn(f"line {line}", lines[-2], out)
        return out

    def test_a_missing_record_file_ends_with_fail_naming_it(self):
        self.assertIn("cannot read", self.assert_record_failure())

    def test_a_record_path_that_is_a_directory_fails_naming_it(self):
        self.record_path.mkdir()
        self.assertIn("cannot read", self.assert_record_failure())

    def test_a_cut_off_last_line_fails_and_lines_before_it_are_checked(self):
        self.record_path.write_text(GOOD + "\n" + GOOD[:-7])
        out = self.assert_record_failure(2)
        self.assertIn("is gone", out)
        self.assertIn("checked 1 recorded calls", out)

    def test_a_broken_line_alone_does_not_pass(self):
        self.record_path.write_text('{"tool": "note_add"\n')
        self.assert_record_failure(1)

    def test_lines_after_a_broken_one_are_checked_too(self):
        self.record_path.write_text(GOOD[:-7] + "\n" + GOOD + "\n")
        out = self.assert_record_failure(1)
        self.assertIn("is gone", out)

    def test_json_that_is_not_a_record_fails_with_its_line(self):
        whole = json.loads(GOOD)
        bad_lines = ["[]", '"text"', "5", "null", "{}"]
        for key in ("tool", "args", "outcome", "reply"):
            bad_lines.append(json.dumps({k: v for k, v in whole.items() if k != key}))
        for bad in bad_lines:
            with self.subTest(bad=bad):
                self.record_path.write_text(GOOD + "\n" + bad + "\n")
                self.assertIn("is gone", self.assert_record_failure(2))

    def test_a_line_that_is_not_utf8_fails_with_its_line(self):
        for bad in [b'{"tool": "note_add", "args": {"body": "\xe2\x82', b'"\xff"']:
            with self.subTest(bad=bad):
                self.record_path.write_bytes(GOOD.encode() + b"\n" + bad)
                self.assertIn("is gone", self.assert_record_failure(2))

    def test_a_missing_or_unusable_mcp_with_a_record_fails_plainly(self):
        self.record_path.write_text(GOOD + "\n" + GOOD + "\n")
        argv = ["tunnel_trial.py", "--addr", "absent", "--record", str(self.record_path), "check", "--mcp"]
        for mcp in (str(Path(self.dir.name, "no-such-mcp")), sys.executable):
            with self.subTest(mcp=mcp):
                out = io.StringIO()
                with mock.patch.object(tt, "REPLY_LIMIT", 1), mock.patch("sys.argv", [*argv, mcp]), redirect_stdout(out):
                    self.assertEqual(tt.main(), 1)
                self.assertTrue(out.getvalue().rstrip().endswith("FAIL check"), out.getvalue())


if __name__ == "__main__":
    unittest.main()
