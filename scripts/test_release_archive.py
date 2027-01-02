import hashlib
import pathlib
import tarfile
import tempfile
import unittest

import release_archive as ra

TAG = {
    "GITHUB_REF_TYPE": "tag",
    "GITHUB_REF_NAME": "v1.2.3-alpha.1",
    "GITHUB_SHA": "a" * 40,
    "GITHUB_REPOSITORY": "o/r",
}


class Source(unittest.TestCase):
    def test_a_tag_is_linked(self):
        self.assertIn("https://github.com/o/r/tree/v1.2.3-alpha.1", ra.source_text(TAG, "1.2.3-alpha.1"))

    def test_a_tag_that_is_not_the_version_is_an_error(self):
        with self.assertRaises(ra.Refused):
            ra.source_text(TAG, "1.2.4")

    def test_anything_else_links_the_commit_and_says_so(self):
        for ref_type in ("branch", ""):
            text = ra.source_text({**TAG, "GITHUB_REF_TYPE": ref_type, "GITHUB_REF_NAME": "x"}, "1.2.3")
            self.assertIn(f"https://github.com/o/r/tree/{'a' * 40}", text)
            self.assertIn("not a release", text)


class Archive(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = pathlib.Path(tmp.name)
        self.repo = self.root / "repo"
        self.bin = self.root / "bin"
        self.out = self.root / "out"
        for folder in (self.repo, self.bin, self.out):
            folder.mkdir()
        (self.repo / "Cargo.toml").write_text('[workspace.package]\nversion = "1.2.3-alpha.1"\n')
        (self.repo / "LICENSE").write_text("agpl")
        (self.repo / "NOTICE").write_text("notice")
        self.skill = self.repo / "skills" / "harbormaster" / "SKILL.md"
        self.skill.parent.mkdir(parents=True)
        self.skill.write_text("skill")
        for name in ra.PROGRAMS:
            (self.bin / name).write_text(name)
        self.third = self.root / "third.txt"
        self.third.write_text("third")
        self.std = self.root / "std.html"
        self.std.write_text("std")

    def build(self):
        return ra.build(self.repo, self.bin, self.third, self.std, self.out, TAG)

    def test_holds_the_programs_and_the_texts(self):
        archive = self.build()
        self.assertEqual(archive.name, "harbormaster-1.2.3-alpha.1-x86_64-linux.tar.gz")
        top = "harbormaster-1.2.3-alpha.1-x86_64-linux"
        with tarfile.open(archive) as tar:
            modes = {m.name: m.mode for m in tar.getmembers() if m.isfile()}
            readme = tar.extractfile(f"{top}/README.md").read().decode()
        self.assertEqual(
            modes,
            {
                f"{top}/harbormaster": 0o755,
                f"{top}/harbormaster-mcp": 0o755,
                f"{top}/LICENSE": 0o644,
                f"{top}/NOTICE": 0o644,
                f"{top}/README.md": 0o644,
                f"{top}/THIRD-PARTY-LICENCES.txt": 0o644,
                f"{top}/RUST-STANDARD-LIBRARY-COPYRIGHT.html": 0o644,
                f"{top}/skills/harbormaster/SKILL.md": 0o644,
            },
        )
        for part in ("v1.2.3-alpha.1", "AGPL-3.0-only", "glibc 2.34", "127.0.0.1:7878"):
            self.assertIn(part, readme)

    def test_the_skill_is_that_of_the_repository_and_the_readme_names_it(self):
        top = "harbormaster-1.2.3-alpha.1-x86_64-linux"
        with tarfile.open(self.build()) as tar:
            skill = tar.extractfile(f"{top}/skills/harbormaster/SKILL.md").read()
            readme = tar.extractfile(f"{top}/README.md").read().decode()
        self.assertEqual(skill, self.skill.read_bytes())
        self.assertIn("skills/harbormaster/SKILL.md", readme)

    def test_a_missing_skill_fails(self):
        self.skill.unlink()
        with self.assertRaisesRegex(ra.Refused, "SKILL.md"):
            self.build()

    def test_the_checksum_file_is_that_of_the_archive(self):
        archive = self.build()
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        line = archive.with_name(archive.name + ".sha256").read_text()
        self.assertEqual(line, f"{digest}  {archive.name}\n")

    def test_a_missing_file_fails(self):
        for missing in (self.bin / "harbormaster-mcp", self.third, self.std, self.repo / "NOTICE"):
            with self.subTest(missing.name):
                text = missing.read_text()
                missing.unlink()
                with self.assertRaises(ra.Refused):
                    self.build()
                missing.write_text(text)


if __name__ == "__main__":
    unittest.main()
