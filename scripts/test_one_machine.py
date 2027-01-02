"""Tests of the commands in docs/ONE-MACHINE.md. Run in scripts/: python3 -m unittest test_one_machine"""

import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
import unittest

PAGE = (Path(__file__).parent.parent / "docs" / "ONE-MACHINE.md").read_text()

STAND_IN = """#!/bin/sh
case $1 in
backup)
    left=$(cat "$HOME/refusals" 2>/dev/null || echo 0)
    if [ "$left" -gt 0 ]; then
        echo $((left - 1)) > "$HOME/refusals"
        exit 1
    fi
    echo board > "$3"
    echo "backed up 3 tasks and 1 notes to $3"
    ;;
restore)
    [ "$3" = turso://:memory: ] || { [ -f "$2" ] || exit 1; cp "$2" "${3#turso://}"; }
    echo "restored $(cat "$HOME/restored" 2>/dev/null || echo 3) tasks and 1 notes"
    ;;
esac
"""


def block(start):
    return next(b for b in re.findall(r"```sh\n(.*?)```", PAGE, re.S) if start in b)


class StandIns(unittest.TestCase):
    """A home folder in which the programs that the page calls are stand-ins."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.bin = self.home / ".local" / "bin"
        self.dir = self.home / ".local" / "share" / "harbormaster" / "backups"
        self.bin.mkdir(parents=True)
        self.dir.mkdir(parents=True)
        self.program("harbormaster", STAND_IN)
        self.program("sleep", "#!/bin/sh\n")

    def program(self, name, text):
        (self.bin / name).write_text(text)
        (self.bin / name).chmod(0o755)

    def sh(self, text):
        env = {"HOME": str(self.home), "PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}"}
        return subprocess.run(["sh", "-c", text], env=env, capture_output=True, text=True, timeout=60)

    def names(self, pattern):
        return sorted(p.name for p in self.dir.glob(pattern))


class BackupScript(StandIns):
    def setUp(self):
        super().setUp()
        text = block("harbormaster-backup <<'EOF'")
        self.script = text.split("<<'EOF'\n", 1)[1].split("\nEOF\n", 1)[0] + "\n"

    def run_script(self):
        return self.sh(self.script)

    def old_backups(self, count):
        """Makes this many old backups and returns their names, the oldest first."""
        names = [f"crew-20000101-{n:06}.backup" for n in range(count)]
        for name in names:
            (self.dir / name).write_text("old")
        return names

    def test_48_backups_are_all_kept(self):
        old = self.old_backups(47)
        self.assertEqual(self.run_script().returncode, 0)
        kept = self.names("crew-*.backup")
        self.assertEqual(len(kept), 48)
        self.assertEqual(kept[:47], old)

    def test_of_49_backups_the_oldest_goes_and_other_files_stay(self):
        old = self.old_backups(48)
        other = ["before-1.backup", "crew.backup", "notes.txt"]
        for name in other:
            (self.dir / name).write_text("other")
        self.assertEqual(self.run_script().returncode, 0)
        kept = self.names("crew-*.backup")
        self.assertEqual(len(kept), 48)
        self.assertEqual(kept[:47], old[1:])
        for name in other:
            self.assertTrue((self.dir / name).exists(), name)

    def test_only_the_newest_failed_copy_is_kept(self):
        older = self.dir / "crew-20000101-000000.backup.bad"
        older.write_text("old")
        (self.home / "restored").write_text("2")
        self.assertEqual(self.run_script().returncode, 1)
        self.assertEqual(len(self.names("*.bad")), 1)
        self.assertFalse(older.exists())

    def test_a_part_left_by_a_stopped_backup_goes_after_a_day(self):
        old = self.dir / "crew-20000101-000000.backup.partial"
        new = self.dir / "crew-20000102-000000.backup.partial"
        for part in (old, new):
            part.write_text("part")
        two_days_ago = time.time() - 2 * 24 * 3600
        os.utime(old, (two_days_ago, two_days_ago))
        self.assertEqual(self.run_script().returncode, 0)
        self.assertEqual(self.names("*.partial"), [new.name])

    def test_a_server_that_is_not_listening_yet_is_asked_again(self):
        (self.home / "refusals").write_text("5")
        done = self.run_script()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(len(self.names("*.backup")), 1)

    def test_it_gives_up_on_a_server_that_stays_away(self):
        (self.home / "refusals").write_text("6")
        self.assertEqual(self.run_script().returncode, 1)
        self.assertEqual(self.names("*"), [])


class Restore(StandIns):
    def setUp(self):
        super().setUp()
        board = self.dir.parent / "crew.db"
        self.program(
            "systemctl",
            "#!/bin/sh\n"
            f'board=$(cat "{board}" 2>/dev/null || echo away)\n'
            'echo "$* ($board)" >> "$HOME/systemctl"\n',
        )
        self.board = board
        self.board.write_text("now")
        (self.dir.parent / "crew.db-wal").write_text("now, not yet in the file")
        (self.dir / "crew-20000101-000000.backup").write_text("then")

    def restore(self, name):
        return self.sh(block("NAME.backup").replace("NAME", name))

    def started(self):
        log = self.home / "systemctl"
        return log.exists() and "start " in log.read_text()

    def old_boards(self):
        return sorted(p.read_text() for p in self.dir.parent.glob("old-*/crew.db*"))

    def test_the_backup_takes_the_place_of_the_board_and_the_server_starts(self):
        done = self.restore("crew-20000101-000000")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.board.read_text(), "then")
        self.assertFalse((self.dir.parent / "crew.db-wal").exists())
        self.assertEqual(self.old_boards(), ["now", "now, not yet in the file"])
        self.assertEqual(
            (self.home / "systemctl").read_text().splitlines(),
            [
                "--user stop harbormaster-backup.timer harbormaster (now)",
                "--user start harbormaster harbormaster-backup.timer (then)",
            ],
        )

    def test_a_mistyped_name_leaves_the_board_and_starts_nothing_on_an_empty_one(self):
        done = self.restore("crew-20000101-00000")
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(self.board.read_text(), "now")
        self.assertTrue((self.dir.parent / "crew.db-wal").exists())
        self.assertFalse(self.started())

    def test_a_board_that_is_gone_can_be_restored(self):
        for file in self.dir.parent.glob("crew.db*"):
            file.unlink()
        done = self.restore("crew-20000101-000000")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.board.read_text(), "then")
        self.assertTrue(self.started())


class Commands(unittest.TestCase):
    def test_the_alpha_3_archive_is_not_taken_to_hold_the_skill(self):
        self.assertNotRegex(PAGE, r"(?m)^\s*V=0\.2\.0-alpha\.3")
        self.assertIn(
            "raw.githubusercontent.com/oakprow-labs/harbormaster/v0.2.0-alpha.3/"
            "skills/harbormaster/SKILL.md",
            PAGE,
        )

    def test_an_upgrade_stops_the_timer_and_starts_it_again(self):
        upgrade = PAGE.split("## 5. Upgrade")[1].split("\n## ")[0]
        for verb in ("stop", "start"):
            self.assertRegex(upgrade, rf"systemctl --user {verb} [a-z. -]*harbormaster-backup\.timer")


if __name__ == "__main__":
    unittest.main()
