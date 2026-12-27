import json
import pathlib
import tempfile
import unittest

import attach_release as ar

TAG = "v1.2.3-alpha.1"


class FakeGh:
    def __init__(self, assets=None, view_error=None):
        self.assets = assets
        self.view_error = view_error
        self.calls = []

    def __call__(self, *args):
        self.calls.append(args)
        command = args[1]
        if command == "view":
            if self.view_error:
                return 1, "", self.view_error
            if self.assets is None:
                return 1, "", "release not found\n"
            return 0, json.dumps({"assets": [{"name": n} for n in self.assets]}), ""
        if command == "download":
            name = args[args.index("--pattern") + 1]
            (pathlib.Path(args[args.index("--dir") + 1]) / name).write_bytes(self.assets[name])
        if command == "create":
            self.assets = {}
        if command == "upload":
            file = pathlib.Path(args[3])
            self.assets[file.name] = file.read_bytes()
        return 0, "", ""

    def commands(self):
        return [c[1] for c in self.calls]


class Attach(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.files = []
        for name in ("a.tar.gz", "a.tar.gz.sha256"):
            file = pathlib.Path(tmp.name) / name
            file.write_text(name)
            self.files.append(file)

    def test_uploads_to_the_release_that_is_there_and_changes_nothing_else(self):
        gh = FakeGh(assets={})
        ar.attach(TAG, self.files, gh)
        self.assertEqual(gh.commands(), ["view", "upload", "upload"])
        self.assertFalse(any("--clobber" in call for call in gh.calls))

    def test_makes_a_draft_when_there_is_no_release(self):
        gh = FakeGh()
        ar.attach(TAG, self.files, gh)
        create = gh.calls[1]
        self.assertEqual(create[:3], ("release", "create", TAG))
        for flag in ("--draft", "--verify-tag", "--prerelease"):
            self.assertIn(flag, create)
        self.assertEqual(gh.commands(), ["view", "create", "upload", "upload"])

    def test_a_final_version_is_not_marked_as_a_prerelease(self):
        gh = FakeGh()
        ar.attach("v1.2.3", self.files, gh)
        self.assertNotIn("--prerelease", gh.calls[1])

    def test_a_second_run_uploads_nothing(self):
        gh = FakeGh(assets={})
        ar.attach(TAG, self.files, gh)
        gh.calls.clear()
        ar.attach(TAG, self.files, gh)
        self.assertNotIn("upload", gh.commands())

    def test_a_different_file_of_the_same_name_is_never_overwritten(self):
        gh = FakeGh(assets={"a.tar.gz.sha256": b"other"})
        with self.assertRaisesRegex(ar.Failed, "differs"):
            ar.attach(TAG, self.files, gh)
        self.assertNotIn("upload", gh.commands())

    def test_an_error_that_is_not_a_missing_release_stops(self):
        gh = FakeGh(view_error="HTTP 502\n")
        with self.assertRaisesRegex(ar.Failed, "502"):
            ar.attach(TAG, self.files, gh)
        self.assertEqual(gh.commands(), ["view"])


if __name__ == "__main__":
    unittest.main()
