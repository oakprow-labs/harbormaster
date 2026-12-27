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
BOT = "github-actions[bot]"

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
if any(word in " ".join(args) for word in state["garbled"]):
    state_file.write_text(json.dumps(state))
    print("<html>")
    sys.exit(0)
if args[:2] == ["run", "download"]:
    into = Path(args[args.index("-D") + 1])
    for leg in Path(state["artifacts"]).glob(args[args.index("-p") + 1]):
        shutil.copytree(leg, into / leg.name)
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
def listed(items):
    # gh --paginate prints one array per page; here a page holds one item.
    state_file.write_text(json.dumps(state))
    pages = [[item] for item in items] if "--paginate" in args else [items[:1]]
    print("".join(json.dumps(page) for page in pages or [[]]))
    sys.exit(0)


if parts == ["issues"] and method == "GET":
    listed(issues)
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
    listed(issue["comments"])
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
            "garbled": [],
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

    def test_long_outputs_do_not_push_survivors_off_the_report(self):
        noisy = "".join(
            f"        FAIL [   0.004s] (1/8) crewlog::busy noisy_{n}\n" + f"    {'x' * 300}\n" * 25
            for n in range(8)
        )
        self.artifact("repeat-turso", noisy)
        self.artifact("mutants-0", "status complete\nmissed src/a.rs:1: x\n")
        self.artifact("mutants-1", "status capped 10 of 30\n")
        self.report(repeat_turso="failure")
        (body,) = self.comments()
        self.assertLessEqual(len(body), 60000 + len(STATUS) + 1)
        self.assertEqual(body.count("```") % 2, 0)
        self.assertIn("missed src/a.rs:1: x", body)
        self.assertIn("mutants-1 stopped at its time cap", body)
        self.assertIn("Output of repeat-turso: crewlog::busy noisy_0", body)

    def test_a_job_that_was_skipped_has_no_result_to_read(self):
        for leg in MUTANTS:
            (self.dir / f"artifacts/nightly-leg-{leg}/{leg}.txt").unlink()
        self.report(mutants="skipped")
        self.assertNotIn("could not read", (self.dir / "summary").read_text())

    def test_the_newest_status_comment_is_the_one_edited(self):
        self.issue("open")
        newer = {"id": 20, "body": f"{STATUS}\nnewer", "edits": 0}
        self.state["issues"][0]["comments"].append(newer | {"user": {"login": BOT}})
        self.report(suite="failure")
        edits = {c["id"]: c["edits"] for c in self.state["issues"][0]["comments"]}
        self.assertEqual(edits, {9: 0, 20: 1})

    def test_a_failed_doctest_is_named(self):
        line = "test crates/crewlog/src/lib.rs - Store (line 4) ... FAILED\n"
        self.artifact("suite-19.0", PASS_LOG + line)
        self.report(suite="failure")
        self.assertIn("suite-19.0: crates/crewlog/src/lib.rs - Store (line 4)", self.comments()[0])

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

    def noted(self):
        path = self.dir / "mutated.txt"
        return path.read_text().strip() if path.exists() else None

    def add_issue(self, number, body=f"{MARK}\nx", user="github-actions[bot]", **more):
        self.state["issues"].append(
            {
                "number": number,
                "state": "open",
                "body": body,
                "user": {"login": user},
                "comments": [],
                **more,
            }
        )

    def test_a_scheduled_night_with_every_shard_read_notes_the_commit(self):
        self.artifact("mutants-1", "status capped 10 of 30\n")
        self.artifact("mutants-2", "status nothing\n")
        done = self.report()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.noted(), SHA)

    def test_a_shard_result_that_is_missing_leaves_the_base_where_it_was(self):
        (self.dir / "artifacts/nightly-leg-mutants-3/mutants-3.txt").unlink()
        self.report()
        self.assertIsNone(self.noted())

    def test_unfinished_mutants_leave_the_base_where_it_was(self):
        for result in ("failure", "cancelled", "skipped"):
            self.report(mutants=result)
            self.assertIsNone(self.noted(), result)

    def test_a_manual_run_does_not_move_the_base(self):
        self.env["GITHUB_EVENT_NAME"] = "workflow_dispatch"
        self.report()
        self.assertIsNone(self.noted())

    def test_survivors_that_could_not_be_written_leave_the_base_where_it_was(self):
        self.artifact("mutants-0", "status complete\nmissed src/a.rs:1: x\n")
        self.state["broken"] = ["issues"]
        self.assertEqual(self.report().returncode, 1)
        self.assertIsNone(self.noted())

    def test_a_cancelled_scheduled_night_is_not_green(self):
        self.issue("open")
        self.report(suite="cancelled")
        self.assertEqual(self.state["issues"][0]["state"], "open")
        self.assertIn("Nightly was cancelled on", self.comments()[-1])

    def test_a_cancelled_manual_run_writes_nothing(self):
        self.env["GITHUB_EVENT_NAME"] = "workflow_dispatch"
        done = self.report(suite="cancelled")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.writes(), [])
        self.assertIn("cancelled", (self.dir / "summary").read_text())

    def test_a_reply_that_is_not_json_on_a_green_night_only_warns(self):
        self.state["garbled"] = ["issues"]
        done = self.report()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("::warning::", done.stdout)

    def test_a_reply_that_is_not_json_on_a_red_night_fails(self):
        self.state["garbled"] = ["issues"]
        done = self.report(suite="failure")
        self.assertEqual(done.returncode, 1)
        self.assertIn("::error::", done.stdout)

    def test_the_oldest_issue_of_the_bot_is_found_on_a_later_page(self):
        self.add_issue(1, body="no mark")
        self.add_issue(2, pull_request={})
        self.add_issue(9)
        self.add_issue(4)
        self.report(suite="failure")
        written = {i["number"]: len(i["comments"]) for i in self.state["issues"]}
        self.assertEqual(written, {1: 0, 2: 0, 9: 0, 4: 1})

    def test_only_the_bots_status_comment_is_edited(self):
        self.issue("open")
        comments = self.state["issues"][0]["comments"]
        bot, other = {"login": "github-actions[bot]"}, {"login": "stranger"}
        comments.insert(0, {"id": 7, "body": "a note", "edits": 0, "user": bot})
        comments.append({"id": 11, "body": f"{STATUS}\nquoted", "edits": 0, "user": other})
        comments.append({"id": 12, "body": "another note", "edits": 0, "user": bot})
        self.report(suite="failure")
        edits = {c["id"]: c["edits"] for c in self.state["issues"][0]["comments"]}
        self.assertEqual(edits, {7: 0, 9: 1, 11: 0, 12: 0})

    def test_a_tests_own_output_does_not_end_its_block(self):
        self.artifact(
            "repeat-turso",
            FAIL_LOG.replace(
                "    thread 'x' panicked",
                "    Summary of things\n    ERROR [db] lost\n    thread 'x' panicked",
            ),
        )
        self.report(repeat_turso="failure")
        (body,) = self.comments()
        self.assertIn("Summary of things", body)
        self.assertIn("panicked at crates/crewlog/tests/busy.rs", body)

    def test_the_output_of_the_first_failure_is_kept(self):
        again = FAIL_LOG.replace("busy.rs:207:5", "busy.rs:999:9")
        self.artifact("repeat-turso", FAIL_LOG + again)
        self.report(repeat_turso="failure")
        (body,) = self.comments()
        self.assertIn("busy.rs:207:5", body)
        self.assertNotIn("busy.rs:999:9", body)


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

    def test_only_completed_scheduled_runs_are_asked_for(self):
        self.base()
        (asked,) = [a for call in self.state["calls"] for a in call if "/runs?" in a]
        self.assertIn("event=schedule", asked)
        self.assertIn("status=completed", asked)

    def test_a_reply_that_is_not_json_falls_back_to_a_day(self):
        self.state["garbled"] = ["actions"]
        self.assertEqual(self.base(), self.scanned)

    def test_the_current_run_is_passed_over(self):
        self.state["runs"] = {
            "55": [f"nightly-mutated-{self.head}"],
            "1": [f"nightly-mutated-{self.old}"],
        }
        self.assertEqual(self.base(), self.old)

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
    def mutants(self, diff, code=0, missed="", sleep=0, timeout=""):
        asked = ["diff", f"{'b' * 40}...{SHA}", "--", "crates/*/src/**"]
        fake(
            self.bin,
            "git",
            f"""
            import sys
            print({diff!r} if sys.argv[1:] == {asked!r} else "", end="")
            """,
        )
        fake(
            self.bin,
            "cargo",
            f"""
            import json, pathlib, signal, sys, time
            def interrupted(*_):
                pathlib.Path("interrupted").touch()
                sys.exit(130)
            signal.signal(signal.SIGINT, interrupted)
            pathlib.Path("args.json").write_text(json.dumps(sys.argv[1:]))
            out = pathlib.Path("mutants.out")
            out.mkdir()
            (out / "mutants.json").write_text(json.dumps([1, 2, 3]))
            (out / "missed.txt").write_text({missed!r})
            (out / "timeout.txt").write_text({timeout!r})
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
        self.assertTrue((self.dir / "interrupted").exists())

    def test_a_mutant_that_timed_out_is_a_survivor(self):
        done, text = self.mutants("diff\n", code=3, timeout="src/a.rs:2: y\n")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(text, "status complete\ntimeout src/a.rs:2: y\n")

    def asked(self):
        self.mutants("diff\n")
        return json.loads((self.dir / "args.json").read_text())

    def test_its_own_shard_of_the_change_runs_against_the_whole_workspace(self):
        args = self.asked()
        for flag, value in [
            ("--shard", "1/4"),
            ("--in-diff", "changes.diff"),
            ("--test-workspace", "true"),
        ]:
            self.assertEqual(args[args.index(flag) + 1], value)
        self.assertEqual((self.dir / "changes.diff").read_text(), "diff\n")

    def test_each_mutant_has_time_for_the_whole_workspace_twice_over(self):
        # cargo-mutants times its baseline on the mutated package alone, but each
        # mutant runs the whole workspace (about 200 s), two of them at once.
        args = self.asked()
        self.assertGreaterEqual(int(args[args.index("--timeout") + 1]), 900)
        self.assertNotIn("--timeout-multiplier", args)
        self.assertNotIn("--minimum-test-timeout", args)

    def test_a_mutant_stops_at_its_first_failure(self):
        self.assertIn("--cargo-test-arg=--fail-fast", self.asked())

    def test_a_crate_without_tests_does_not_fail_the_baseline(self):
        self.assertIn("--cargo-test-arg=--no-tests=pass", self.asked())

    def test_failing_unmutated_tests_fail_the_shard(self):
        done, text = self.mutants("diff\n", code=4)
        self.assertEqual(done.returncode, 4)
        self.assertEqual(text, "status error 4\n")


def jobs():
    """Each job of the workflow and the text of its steps."""
    text = WORKFLOW.read_text().split("\njobs:\n")[1]
    parts = re.split(r"(?m)^  ([\w-]+):\n", text)[1:]
    return {name: body.split("\n      - ")[1:] for name, body in zip(parts[::2], parts[1::2])}


class Workflow(unittest.TestCase):
    def test_every_filtered_binary_is_a_test_file(self):
        for name, least in (("repeat-tests.txt", 10), ("repeat-tests-windows.txt", 3)):
            listed = SCRIPT.with_name(name).read_text().split()
            self.assertGreater(len(listed), least)
            for binary in listed:
                crate, file = binary.split("::")
                path = ROOT / "crates" / crate / "tests" / f"{file}.rs"
                self.assertTrue(path.is_file(), path)

    def test_the_restore_lock_test_is_repeated(self):
        self.assertIn("crewlog::restore", SCRIPT.with_name("repeat-tests.txt").read_text().split())

    def test_the_tested_commit_names_the_repeated_tests(self):
        # A schedule takes the workflow from main but tests another commit.
        self.assertNotIn("binary_id(=crewlog", WORKFLOW.read_text())
        self.assertIn("scripts/repeat-tests.txt", WORKFLOW.read_text())

    def test_the_store_race_tests_are_repeated(self):
        listed = SCRIPT.with_name("repeat-tests.txt").read_text().split()
        for binary in ("crewlog::turso_store", "crewlog::pg_store", "crewlog::mvcc"):
            self.assertIn(binary, listed)

    def test_a_red_repeat_is_neither_retried_nor_hidden_by_tee(self):
        for job in ("suite", "repeat-pg", "repeat-turso"):
            (run,) = [s for s in jobs()[job] if "cargo nextest run" in s]
            self.assertIn("set -o pipefail", run)
            self.assertIn("--retries 0", run)
        for job in ("repeat-pg", "repeat-turso"):
            (run,) = [s for s in jobs()[job] if "cargo nextest run" in s]
            self.assertIn("--stress-duration 30m", run)

    def test_the_report_runs_after_a_failure_and_may_write_the_issue(self):
        report = WORKFLOW.read_text().split("\n  report:\n")[1]
        self.assertIn("if: always() && needs.prepare.result != 'skipped'", report)
        self.assertIn("issues: write", report)

    def test_a_failed_upload_turns_no_job_red(self):
        uploads = [s for steps in jobs().values() for s in steps if "upload-artifact@" in s]
        self.assertGreater(len(uploads), 4)
        for step in uploads:
            self.assertIn("continue-on-error: true", step)

    def test_nothing_can_stop_the_report_before_it_is_written(self):
        checkout, report, *_ = jobs()["report"]
        self.assertIn("actions/checkout@", checkout)
        self.assertIn("nightly.py report", report)

    def test_the_report_expects_the_legs_the_workflow_uploads(self):
        sys.path.insert(0, str(SCRIPT.parent))
        import nightly

        self.assertEqual(sorted(nightly.LEGS), sorted(LEGS + MUTANTS))


if __name__ == "__main__":
    unittest.main()
