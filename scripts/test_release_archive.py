import hashlib
import json
import pathlib
import tarfile
import tempfile
import unittest
import zipfile
from unittest import mock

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
        for name in ra.PROGRAMS:
            (self.bin / name).write_text(name)
            (self.bin / f"{name}.exe").write_text(name)
        self.third = self.root / "third.txt"
        self.third.write_text("third")
        self.std = self.root / "std.html"
        self.std.write_text("std")

    def build(self, platform=ra.PLATFORM):
        return ra.build(self.repo, self.bin, self.third, self.std, self.out, TAG, platform=platform)

    def mcp_config(self, readme):
        line = next(line.strip() for line in readme.splitlines() if '"mcpServers"' in line)
        return json.loads(line)["mcpServers"]["harbormaster"]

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
            },
        )
        for part in ("v1.2.3-alpha.1", "AGPL-3.0-only", "glibc 2.34", "127.0.0.1:7878"):
            self.assertIn(part, readme)
        self.assertEqual(self.mcp_config(readme)["command"], "/path/to/harbormaster-mcp")

    def test_the_checksum_file_is_that_of_the_archive(self):
        archive = self.build()
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        line = archive.with_name(archive.name + ".sha256").read_text()
        self.assertEqual(line, f"{digest}  {archive.name}\n")

    def test_the_checksum_line_ends_in_a_plain_newline_on_every_system(self):
        def as_on_windows(path, data, encoding=None, errors=None, newline=None):
            with path.open("w", encoding=encoding, errors=errors, newline=newline or "\r\n") as file:
                return file.write(data)

        with mock.patch.object(pathlib.Path, "write_text", as_on_windows):
            archive = self.build("x86_64-windows")
        self.assertNotIn(b"\r", archive.with_name(archive.name + ".sha256").read_bytes())

    def test_arm_linux_is_a_tar_gz_with_the_same_programs(self):
        archive = self.build("aarch64-linux")
        self.assertEqual(archive.name, "harbormaster-1.2.3-alpha.1-aarch64-linux.tar.gz")
        top = "harbormaster-1.2.3-alpha.1-aarch64-linux"
        with tarfile.open(archive) as tar:
            names = {m.name for m in tar.getmembers() if m.isfile()}
            readme = tar.extractfile(f"{top}/README.md").read().decode()
        self.assertIn(f"{top}/harbormaster", names)
        self.assertIn(f"{top}/harbormaster-mcp", names)
        self.assertNotIn(f"{top}/harbormaster.exe", names)
        for part in ("Linux on Arm", "glibc 2.34", "127.0.0.1:7878"):
            self.assertIn(part, readme)
        self.assertEqual(self.mcp_config(readme)["command"], "/path/to/harbormaster-mcp")

    def test_windows_is_a_zip_with_exe_programs(self):
        archive = self.build("x86_64-windows")
        self.assertEqual(archive.name, "harbormaster-1.2.3-alpha.1-x86_64-windows.zip")
        top = "harbormaster-1.2.3-alpha.1-x86_64-windows"
        with zipfile.ZipFile(archive) as zip_file:
            entries = {info.filename: info for info in zip_file.infolist() if not info.is_dir()}
            readme = zip_file.read(f"{top}/README.md").decode()
        self.assertEqual(
            set(entries),
            {
                f"{top}/harbormaster.exe",
                f"{top}/harbormaster-mcp.exe",
                f"{top}/LICENSE",
                f"{top}/NOTICE",
                f"{top}/README.md",
                f"{top}/THIRD-PARTY-LICENCES.txt",
                f"{top}/RUST-STANDARD-LIBRARY-COPYRIGHT.html",
            },
        )
        for name in ("harbormaster.exe", "harbormaster-mcp.exe"):
            self.assertEqual((entries[f"{top}/{name}"].external_attr >> 16) & 0o777, 0o755)
        for part in ("Windows", "harbormaster.exe", "harbormaster-mcp.exe", "127.0.0.1:7878", "New-Item",
                     "64-bit Windows 10", "not signed"):
            self.assertIn(part, readme)
        self.assertNotIn("glibc", readme)
        self.assertEqual(self.mcp_config(readme)["command"], "C:/path/to/harbormaster-mcp.exe")

    def test_a_windows_program_that_needs_the_visual_c_runtime_is_refused(self):
        for library in (b"VCRUNTIME140.dll", b"vcruntime140_1.dll", b"MSVCP140.dll"):
            with self.subTest(library):
                (self.bin / "harbormaster-mcp.exe").write_bytes(b"MZ\0" + library + b"\0")
                with self.assertRaisesRegex(ra.Refused, "harbormaster-mcp.exe"):
                    self.build("x86_64-windows")

    def test_an_unknown_platform_is_refused(self):
        with self.assertRaises(ra.Refused):
            self.build("sparc-linux")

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
