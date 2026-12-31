import json
import pathlib
import tempfile
import unittest

import third_party_licences as tp

DENY = """
[licenses]
allow = ["MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception"]
exceptions = [{ allow = ["AGPL-3.0-only"], crate = "ours" }]
"""


class Expression(unittest.TestCase):
    ALLOW = {"MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception"}

    def test_allowed(self):
        for text in (
            "MIT",
            "MIT OR GPL-3.0-only",
            "GPL-3.0-only OR MIT",
            "MIT AND Apache-2.0",
            "MIT/Apache-2.0",
            "Apache-2.0 / MPL-2.0",
            "(MIT OR GPL-2.0) AND Apache-2.0",
            "Apache-2.0 WITH LLVM-exception",
        ):
            with self.subTest(text):
                self.assertTrue(tp.allowed(text, self.ALLOW))

    def test_refused(self):
        for text in (
            "GPL-3.0-only",
            "MIT AND GPL-3.0-only",
            "(MIT OR Apache-2.0) AND GPL-2.0",
            "MIT WITH LLVM-exception",
            "AGPL-3.0-only",
        ):
            with self.subTest(text):
                self.assertFalse(tp.allowed(text, self.ALLOW))

    def test_a_broken_expression_is_an_error(self):
        for text in ("", "MIT OR", "(MIT", "MIT)", "MIT Apache-2.0"):
            with self.subTest(text), self.assertRaises(tp.Refused):
                tp.allowed(text, self.ALLOW)


def package(name, root, licence="MIT", kind="lib", license_file=None):
    return {
        "id": name,
        "name": name,
        "version": "1.0.0",
        "license": licence,
        "license_file": license_file,
        "manifest_path": str(root / name / "Cargo.toml"),
        "targets": [{"kind": [kind]}],
    }


def node(name, *deps):
    return {"id": name, "deps": [{"pkg": d, "dep_kinds": [{"kind": k}]} for d, k in deps]}


class Linked(unittest.TestCase):
    def test_only_what_ends_up_in_the_programs(self):
        root = pathlib.Path("/x")
        names = ["app", "used", "deeper", "tested", "built", "macro", "macrodep", "other"]
        metadata = {
            "packages": [package(n, root, kind="proc-macro" if n == "macro" else "lib") for n in names],
            "workspace_members": ["app", "other"],
            "resolve": {
                "nodes": [
                    node("app", ("used", None), ("tested", "dev"), ("built", "build"), ("macro", None)),
                    node("used", ("deeper", None)),
                    node("macro", ("macrodep", None)),
                    *[node(n) for n in ("deeper", "tested", "built", "macrodep", "other")],
                ]
            },
        }
        self.assertEqual([p["name"] for p in tp.linked(metadata, ["app"])], ["app", "deeper", "used"])

    def test_an_unknown_program_is_an_error(self):
        with self.assertRaises(tp.Refused):
            tp.linked({"packages": [], "workspace_members": [], "resolve": {"nodes": []}}, ["app"])


class Collect(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = pathlib.Path(tmp.name)
        self.fallbacks = self.root / "fallbacks"
        self.fallbacks.mkdir()
        self.policy = tp.read_policy(DENY)
        self.index({})

    def write(self, path, text):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)

    def index(self, entries):
        (self.fallbacks / "index.json").write_text(json.dumps(entries))

    def collect(self, *packages):
        return tp.render(tp.collect(packages, self.policy, self.fallbacks))

    def refused(self, *packages):
        with self.assertRaises(tp.Refused) as caught:
            self.collect(*packages)
        return str(caught.exception)

    def test_takes_every_licence_and_notice_file_of_the_crate(self):
        self.write("a/LICENSE-MIT", "mit text of a")
        self.write("a/NOTICE", "notice of a")
        self.write("a/vendor/c/COPYING", "text of the vendored part")
        self.write("a/LICENSES/Apache-2.0.txt", "apache text in a folder")
        self.write("a/src/license.rs", "not a licence")
        text = self.collect(package("a", self.root))
        for part in ("a 1.0.0", "mit text of a", "notice of a", "vendored part", "apache text in a folder"):
            self.assertIn(part, text)
        self.assertNotIn("not a licence", text)

    def test_a_named_licence_file_in_a_folder_is_taken(self):
        self.write("a/legal/terms.txt", "terms of a")
        self.assertIn("terms of a", self.collect(package("a", self.root, license_file="legal/terms.txt")))

    def test_leaves_out_a_gpl_text_that_is_only_the_other_choice(self):
        self.write("a/LICENSE", "bsd text")
        self.write("a/c/COPYING", "                    GNU GENERAL PUBLIC LICENSE\n")
        self.assertNotIn("GNU GENERAL", self.collect(package("a", self.root)))

    def test_the_same_text_is_printed_once(self):
        self.write("a/LICENSE", "shared text")
        self.write("b/LICENSE", "shared text")
        text = self.collect(package("a", self.root), package("b", self.root))
        self.assertEqual(text.count("shared text"), 1)
        self.assertIn("a 1.0.0", text)
        self.assertIn("b 1.0.0", text)

    def test_a_crate_without_a_text_fails_and_all_are_named(self):
        self.write("a/README.md", "no licence here")
        self.write("b/NOTICE", "a notice is not a licence")
        message = self.refused(package("a", self.root), package("b", self.root))
        self.assertIn("a 1.0.0: no licence text", message)
        self.assertIn("b 1.0.0: no licence text", message)

    def test_an_empty_file_is_no_text(self):
        self.write("a/LICENSE", "  \n")
        self.assertIn("no licence text", self.refused(package("a", self.root)))

    def test_a_licence_that_deny_toml_does_not_allow_fails(self):
        self.write("a/LICENSE", "text")
        self.assertIn("GPL-3.0-only", self.refused(package("a", self.root, "GPL-3.0-only")))

    def test_an_exception_holds_for_its_crate_only(self):
        self.write("ours/LICENSE", "text")
        self.write("a/LICENSE", "text")
        self.collect(package("ours", self.root, "AGPL-3.0-only"))
        self.assertIn("not allowed", self.refused(package("a", self.root, "AGPL-3.0-only")))

    def test_the_stored_text_is_used_for_a_crate_that_ships_none(self):
        self.write("a/README.md", "")
        self.write("fallbacks/family/LICENSE", "stored text")
        self.index({"a": {"declared": "MIT", "dir": "family", "source": "https://example.org/a"}})
        text = self.collect(package("a", self.root))
        self.assertIn("stored text", text)
        self.assertIn("https://example.org/a", text)

    def test_the_crates_own_text_wins(self):
        self.write("a/LICENSE", "own text")
        self.write("fallbacks/family/LICENSE", "stored text")
        self.index({"a": {"declared": "MIT", "dir": "family", "source": "s"}})
        self.assertNotIn("stored text", self.collect(package("a", self.root)))

    def test_a_stored_text_for_another_licence_fails(self):
        self.write("a/README.md", "")
        self.write("fallbacks/family/LICENSE", "stored text")
        self.index({"a": {"declared": "Apache-2.0", "dir": "family", "source": "s"}})
        self.assertIn("stored for", self.refused(package("a", self.root)))

    def test_a_crate_with_only_a_licence_file_needs_its_licence_named(self):
        self.write("a/LICENSE", "text")
        crate = package("a", self.root, None, license_file="LICENSE")
        self.assertIn("names no licence", self.refused(crate))
        self.index({"a": {"declared": None, "license": "Apache-2.0"}})
        self.assertIn("text", self.collect(crate))


if __name__ == "__main__":
    unittest.main()
