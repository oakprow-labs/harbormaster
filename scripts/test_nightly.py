"""Tests for nightly.py, with a fake gh and a fake cargo on PATH."""

import json
import os
import re
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("nightly.py")
ROOT = SCRIPT.parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "nightly.yml"
REPO = "o/r"
SHA = "a" * 40
MARK = "<!-- nightly-issue -->"
STATUS = "<!-- nightly-status -->"

FAKE_GH = """
import json, os, shutil, sys
from pathlib import Path

state_file = Path(os.environ["FAKE_STATE"])
state = json.loads(state_file.read_text())
args = sys.argv[1:]
state["calls"].append(args)


def done(value=None, code=0):
    state_file.write_text(json.dumps(state))
    if value is not None:
        print(json.dumps(value))
    sys.exit(code)


if any(word in " ".join(args) for word in state["broken"]):
    print("HTTP 500", file=sys.stderr)
    done(code=1)
if args[:2] == ["run", "download"]:
    shutil.copytree(state["artifacts"], args[args.index("-D") + 1], dirs_exist_ok=True)
    done()

method = args[args.index("-X") + 1] if "-X" in args else "GET"
path = next(a for a in args if a.startswith("repos/")).split("?")[0]
fields = {}
for flag, pair in zip(args, args[1:]):
    if flag in ("-f", "-F"):
        key, value = pair.split("=", 1)
        fields[key] = Path(value[1:]).read_text() if value.startswith("@") else value
parts = path.split("/")[3:]
issues = state["issues"]

if parts[0] == "actions":
    if parts[-1] == "runs":
        done({"workflow_runs": [{"id": int(i)} for i in state["runs"]]})
    done({"artifacts": [{"name": n} for n in state["runs"][parts[2]]]})
if parts == ["issues"] and method == "GET":
    done(issues)
if parts == ["issues"]:
    issues.append({"number": 7, "state": "open", "body": fields["body"],
                   "user": {"login": "github-actions[bot]"}, "comments": []})
    done({"number": 7})
if parts[1] == "comments":
    for issue in issues:
        for comment in issue["comments"]:
            if comment["id"] == int(parts[2]):
                comment["body"] = fields["body"]
                comment["edits"] += 1
    done({})
issue = next(i for i in issues if i["number"] == int(parts[1]))
if parts[2:] == ["comments"] and method == "GET":
    done(issue["comments"])
if parts[2:] == ["comments"]:
    state["next"] += 1
    issue["comments"].append({"id": state["next"], "body": fields["body"], "edits": 0,
                              "user": {"login": "github-actions[bot]"}})
    done({})
issue["state"] = fields["state"]
done({})
"""

PASS_LOG = """\
 Stress test iteration 1 (00:00:00/00:30:00 elapsed so far, 00:30:00 remaining)
 Stress test [  38.612s] iteration 1: 170 tests run: 170 passed, 0 skipped
 Stress test [  37.029s] iteration 2: 170 tests run: 170 passed, 0 skipped
     Summary [  75.641s] 2 stress run iterations: 2 passed
"""

FAIL_LOG = """\
 Stress test [   1.002s] iteration 1: 8 tests run: 8 passed, 0 skipped
        FAIL [   0.004s] [2] (5/8) crewlog::busy a_read_is_not_blocked
  stdout ───

    running 1 test
    test a_read_is_not_blocked ... FAILED

  stderr ───

    thread 'x' panicked at crates/crewlog/tests/busy.rs:207:5:
    ping @someone about ``` this

 Stress test [   0.985s] iteration 2: 8 tests run: 7 passed, 1 failed, 0 skipped
 Stress test [   1.003s] iteration 3: 8 tests run: 8 passed, 0 skipped
     TIMEOUT [ 600.004s] [4] (8/8) harbormaster::reliability kill_9
"""

LEGS = ["suite-18.7", "suite-19.0", "repeat-18.7", "repeat-19.0", "repeat-turso", "repeat-windows"]
MUTANTS = [f"mutants-{n}" for n in range(4)]


def fake(folder, name, body):
    path = folder / name
    path.write_text(f"#!{sys.executable}\n{textwrap.dedent(body)}")
    path.chmod(0o755)


class Case(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = Path(temp.name)
        self.bin = self.dir / "bin"
        self.bin.mkdir()
        fake(self.bin, "gh", FAKE_GH)
        self.state = {
            "calls": [],
            "broken": [],
            "issues": [],
            "runs": {},
            "next": 100,
            "artifacts": str(self.dir / "artifacts"),
        }
        self.env = {
            **os.environ,
            "PATH": f"{self.bin}{os.pathsep}{os.environ['PATH']}",
            "FAKE_STATE": str(self.dir / "state.json"),
            "GITHUB_REPOSITORY": REPO,
            "GITHUB_RUN_ID": "55",
            "GITHUB_EVENT_NAME": "schedule",
            "GITHUB_OUTPUT": str(self.dir / "output"),
            "GITHUB_STEP_SUMMARY": str(self.dir / "summary"),
            "RUN_URL": "https://example/run/55",
        }

    def script(self, *args, cwd=None):
        Path(self.env["FAKE_STATE"]).write_text(json.dumps(self.state))
        done = subprocess.run(
            [sys.executable, str(SCRIPT), *args],
            env=self.env,
            cwd=cwd or self.dir,
            check=False,
            capture_output=True,
            text=True,
            timeout=60,
        )
        self.state = json.loads(Path(self.env["FAKE_STATE"]).read_text())
        return done


class Report(Case):
    def artifact(self, leg, text):
        suffix = "txt" if leg.startswith("mutants") else "log"
        folder = self.dir / "artifacts" / f"nightly-leg-{leg}"
        folder.mkdir(parents=True, exist_ok=True)
        (folder / f"{leg}.{suffix}").write_text(text)

    def setUp(self):
        super().setUp()
        for leg in LEGS:
            self.artifact(leg, PASS_LOG)
        for leg in MUTANTS:
            self.artifact(leg, "status complete\n")

    def report(self, **results):
        jobs = {
            "prepare": "success",
            "suite": "success",
            "repeat-pg": "success",
            "repeat-turso": "success",
            "mutants": "success",
        }
        jobs.update({k.replace("_", "-"): v for k, v in results.items()})
        needs = {name: {"result": result, "outputs": {}} for name, result in jobs.items()}
        needs["prepare"]["outputs"] = {"sha": SHA, "base": "b" * 40}
        self.env["NEEDS"] = json.dumps(needs)
        return self.script("report")

    def issue(self, state):
        self.state["issues"] = [
            {
                "number": 3,
                "state": state,
                "body": f"{MARK}\nhello",
                "user": {"login": "github-actions[bot]"},
                "comments": [
                    {
                        "id": 9,
                        "body": f"{STATUS}\nold",
                        "edits": 0,
                        "user": {"login": "github-actions[bot]"},
                    }
                ],
            }
        ]

    def writes(self):
        return [c for c in self.state["calls"] if "-X" in c]

    def comments(self):
        return [c["body"] for c in self.state["issues"][0]["comments"]]

    def test_green_night_without_an_issue_writes_nothing(self):
        done = self.report()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.writes(), [])
        summary = (self.dir / "summary").read_text()
        self.assertIn("All passed", summary)
        self.assertIn("repeat-turso 2", summary)

    def test_green_night_closes_an_open_issue(self):
        self.issue("open")
        done = self.report()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.state["issues"][0]["state"], "closed")
        self.assertIn(f"green at `{SHA}`", self.comments()[-1])
        self.assertEqual(self.comments()[0], f"{STATUS}\nold")

    def test_red_night_opens_an_issue_with_the_test_and_its_output(self):
        self.artifact("repeat-turso", FAIL_LOG)
        done = self.report(repeat_turso="failure")
        self.assertEqual(done.returncode, 0, done.stderr)
        issue = self.state["issues"][0]
        self.assertIn(MARK, issue["body"])
        (body,) = self.comments()
        self.assertTrue(body.startswith(STATUS))
        self.assertIn("Nightly failed on", body)
        self.assertIn("repeat-turso: crewlog::busy a_read_is_not_blocked", body)
        self.assertIn("repeat-turso: harbormaster::reliability kill_9", body)
        self.assertIn("panicked at crates/crewlog/tests/busy.rs", body)
        self.assertNotIn("@someone", body)
        self.assertEqual(body.count("```") % 2, 0)

    def test_a_failed_job_without_a_named_test_says_so(self):
        done = self.report(suite="failure")
        self.assertEqual(done.returncode, 0, done.stderr)
        (body,) = self.comments()
        self.assertIn("suite failure", body)
        self.assertIn("No failing test is named", body)

    def test_red_night_reopens_a_closed_issue_with_a_new_comment(self):
        self.issue("closed")
        done = self.report(suite="failure")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.state["issues"][0]["state"], "open")
        self.assertEqual(len(self.comments()), 2)

    def test_red_night_edits_the_status_comment_of_an_open_issue(self):
        self.issue("open")
        self.report(suite="failure")
        self.assertEqual(len(self.comments()), 1)
        self.assertIn("Nightly failed on", self.comments()[0])

    def test_survivors_alone_are_listed_and_are_not_a_failure(self):
        self.artifact("mutants-2", "status complete\nmissed src/a.rs:1: replace x\n")
        done = self.report()
        self.assertEqual(done.returncode, 0, done.stderr)
        (body,) = self.comments()
        self.assertIn("tests passed, but mutants survived", body)
        self.assertIn("missed src/a.rs:1: replace x", body)
        self.assertNotIn("failed", body.split("\n")[1])

    def test_a_capped_shard_is_named_and_is_no_survivor(self):
        self.artifact("mutants-1", "status capped 10 of 30\n")
        self.report()
        self.assertEqual(self.writes(), [])
        self.assertIn(
            "mutants-1 stopped at its time cap after 10 of 30", (self.dir / "summary").read_text()
        )

    def test_a_shard_that_did_not_finish_says_why(self):
        self.artifact("mutants-0", "status error 4\n")
        self.report(mutants="failure")
        self.assertIn("mutants-0 did not finish: cargo-mutants exited 4", self.comments()[0])

    def test_unreadable_results_are_their_own_lines_and_never_survivors(self):
        (self.dir / "artifacts/nightly-leg-mutants-3/mutants-3.txt").unlink()
        self.issue("open")
        done = self.report()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.state["issues"][0]["state"], "closed")
        self.assertIn("could not read the result of mutants-3", self.comments()[-1])
        self.assertNotIn("survived", self.comments()[-1])

    def test_nothing_to_download_on_a_green_night_is_not_red(self):
        self.state["broken"] = ["run download"]
        done = self.report()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.writes(), [])
        self.assertIn("could not read the result of suite-18.7", (self.dir / "summary").read_text())

    def test_a_broken_issue_api_on_a_green_night_only_warns(self):
        self.state["broken"] = ["issues"]
        done = self.report()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("::warning::", done.stdout)

    def test_a_report_that_cannot_be_written_fails(self):
        self.state["broken"] = ["issues"]
        done = self.report(suite="failure")
        self.assertEqual(done.returncode, 1)
        self.assertIn("::error::", done.stdout)

    def test_running_only_the_report_again_changes_nothing_else(self):
        self.artifact("mutants-0", "status complete\ntimeout src/a.rs:2: replace y\n")
        self.report()
        first = self.comments()
        done = self.report()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(len(self.state["issues"]), 1)
        self.assertEqual(len(self.comments()), len(first))
        self.assertNotIn("could not read", self.comments()[0])

    def test_a_manual_green_run_never_closes(self):
        self.issue("open")
        self.env["GITHUB_EVENT_NAME"] = "workflow_dispatch"
        self.report()
        self.assertEqual(self.writes(), [])

    def test_an_issue_written_by_someone_else_is_left_alone(self):
        self.issue("open")
        self.state["issues"][0]["user"]["login"] = "stranger"
        self.report()
        self.assertEqual(self.writes(), [])


class Base(Case):
    def setUp(self):
        super().setUp()
        self.repo = self.dir / "repo"
        self.repo.mkdir()
        self.git("init", "-q")
        self.old = self.commit("2020-01-01T00:00:00Z")
        self.scanned = self.commit("2020-01-02T00:00:00Z")
        self.head = self.commit(None)

    def git(self, *args, **env):
        return subprocess.run(
            [
                "git",
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
                *args,
            ],
            cwd=self.repo,
            env={**self.env, **env},
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()

    def commit(self, date):
        dates = {"GIT_COMMITTER_DATE": date} if date else {}
        self.git("commit", "-q", "--allow-empty", "-m", "c", **dates)
        return self.git("rev-parse", "HEAD")

    def base(self):
        done = self.script("base", self.head, cwd=self.repo)
        self.assertEqual(done.returncode, 0, done.stderr)
        output = dict(line.split("=", 1) for line in (self.dir / "output").read_text().split())
        self.assertEqual(output["sha"], self.head)
        return output["base"]

    def test_the_newest_scheduled_run_that_mutated_gives_the_base(self):
        self.state["runs"] = {
            "3": ["nightly-leg-suite-19.0"],
            "2": [f"nightly-mutated-{self.scanned}"],
            "1": [f"nightly-mutated-{self.old}"],
        }
        self.assertEqual(self.base(), self.scanned)

    def test_without_an_earlier_run_the_base_is_a_day_old(self):
        self.assertEqual(self.base(), self.scanned)

    def test_a_commit_that_is_not_in_the_history_is_passed_over(self):
        self.state["runs"] = {
            "2": [f"nightly-mutated-{'f' * 40}"],
            "1": [f"nightly-mutated-{self.old}"],
        }
        self.assertEqual(self.base(), self.old)

    def test_an_api_error_falls_back_to_a_day(self):
        self.state["broken"] = ["actions"]
        self.assertEqual(self.base(), self.scanned)


class Mutants(Case):
    def mutants(self, diff, code=0, missed="", sleep=0):
        fake(
            self.bin,
            "git",
            f"""
            print({diff!r}, end="")
            """,
        )
        fake(
            self.bin,
            "cargo",
            f"""
            import json, pathlib, time
            out = pathlib.Path("mutants.out")
            out.mkdir()
            (out / "mutants.json").write_text(json.dumps([1, 2, 3]))
            (out / "missed.txt").write_text({missed!r})
            (out / "caught.txt").write_text("c\\n")
            time.sleep({sleep})
            raise SystemExit({code})
            """,
        )
        self.env.update(BASE="b" * 40, SHA=SHA, CAP_SECONDS="2")
        done = self.script("mutants", "1/4")
        return done, (self.dir / "mutants-1.txt").read_text()

    def test_a_complete_run_lists_its_survivors(self):
        done, text = self.mutants("diff\n", code=2, missed="src/a.rs:1: x\n")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(text, "status complete\nmissed src/a.rs:1: x\n")

    def test_no_source_change_runs_nothing(self):
        done, text = self.mutants("", code=9)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(text, "status nothing\n")

    def test_the_cap_ends_the_run_without_failing_it(self):
        done, text = self.mutants("diff\n", sleep=30)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(text, "status capped 1 of 3\n")

    def test_failing_unmutated_tests_fail_the_shard(self):
        done, text = self.mutants("diff\n", code=4)
        self.assertEqual(done.returncode, 4)
        self.assertEqual(text, "status error 4\n")


class Workflow(unittest.TestCase):
    def test_every_filtered_binary_is_a_test_file(self):
        names = re.findall(r"binary_id\(=([\w-]+)::(\w+)\)", WORKFLOW.read_text())
        self.assertGreater(len(names), 10)
        for crate, binary in names:
            path = ROOT / "crates" / crate / "tests" / f"{binary}.rs"
            self.assertTrue(path.is_file(), path)

    def test_the_report_expects_the_legs_the_workflow_uploads(self):
        sys.path.insert(0, str(SCRIPT.parent))
        import nightly

        self.assertEqual(sorted(nightly.LEGS), sorted(LEGS + MUTANTS))


if __name__ == "__main__":
    unittest.main()
