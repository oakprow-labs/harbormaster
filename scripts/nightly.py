#!/usr/bin/env python3
"""The parts of the nightly run that are more than a few lines (.github/workflows/nightly.yml).

nightly.py base SHA       the commit whose changes are mutated, written to GITHUB_OUTPUT
nightly.py mutants N/K    one shard of cargo-mutants on those changes, into mutants-N.txt
nightly.py report         the results of every job, onto the "Nightly CI" issue
"""

import json
import os
import re
import signal
import subprocess
import sys
import tempfile
from datetime import UTC, datetime
from pathlib import Path

MARK = "<!-- nightly-issue -->"
STATUS = "<!-- nightly-status -->"
BOT = "github-actions[bot]"
# GitHub takes at most 65,536 characters in a comment.
LIMIT = 60000
# Each result file and the job that writes it.
LEGS = {
    "suite-18.7": "suite",
    "suite-19.0": "suite",
    "repeat-18.7": "repeat-pg",
    "repeat-19.0": "repeat-pg",
    "repeat-turso": "repeat-turso",
    "repeat-windows": "repeat-turso",
    "mutants-0": "mutants",
    "mutants-1": "mutants",
    "mutants-2": "mutants",
    "mutants-3": "mutants",
}
FAILED = re.compile(
    r"^\s+(?:FAIL(?: \+ LEAK)?|FL\+LK|LEAK-FAIL|TIMEOUT|ABORT|SIG\w+)\s+\[[^\]]*\]"
    r"(?:\s+\[[^\]]*\])?(?:\s+\([^)]*\))?\s+(\S+) (\S+)\s*$"
)
DOCTEST = re.compile(r"^test (\S+\.rs - .*) \.\.\. FAILED$")
# A test's own output is indented too, so match nextest's lines exactly.
BLOCK_END = re.compile(
    r"^(?:─{4}| Stress test | {5}Summary \[|error: |\s+[A-Z][A-Z+ -]+\s+\[[ >]*[\d.]+s\])"
)
ITERATION = re.compile(r"Stress test \[[^\]]*\] iteration (\d+)")
ZERO_WIDTH = "\u200b"


def gh(*args):
    return subprocess.run(
        ["gh", *args], check=True, capture_output=True, text=True, timeout=300
    ).stdout


def api(*args):
    return json.loads(gh("api", *args) or "null")


def pages(path):
    """Every item of a paginated list; gh prints one array per page or one for all."""
    text, items, decoder = gh("api", "--paginate", path).strip(), [], json.JSONDecoder()
    while text:
        page, end = decoder.raw_decode(text)
        items += page
        text = text[end:].strip()
    return items


def output(**values):
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
        out.writelines(f"{key}={value}\n" for key, value in values.items())


def git(*args):
    return subprocess.run(["git", *args], check=False, capture_output=True, text=True, timeout=600)


def last_mutated(sha):
    """The head that the last scheduled run to finish its mutants had tested."""
    repo = os.environ["GITHUB_REPOSITORY"]
    runs = api(
        f"repos/{repo}/actions/workflows/nightly.yml/runs"
        "?event=schedule&status=completed&per_page=30"
    )["workflow_runs"]
    for run in runs:
        if str(run["id"]) == os.environ["GITHUB_RUN_ID"]:
            continue
        found = api(f"repos/{repo}/actions/runs/{run['id']}/artifacts?per_page=100")
        for artifact in found["artifacts"]:
            name = re.fullmatch(r"nightly-mutated-([0-9a-f]{40})", artifact["name"])
            if name and git("merge-base", "--is-ancestor", name[1], sha).returncode == 0:
                return name[1]
    return None


def base(sha):
    try:
        found = last_mutated(sha)
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired, ValueError) as error:
        print(f"::warning::could not ask for earlier runs: {error}")
        found = None
    why = "the head of the last scheduled run that mutated"
    if not found:
        why = "24 hours ago"
        found = git("rev-list", "-1", "--first-parent", "--before=24 hours ago", sha).stdout.strip()
    if not found:
        why = "the first commit"
        found = git("rev-list", "--max-parents=0", sha).stdout.split()[-1]
    print(f"testing {sha}, mutating since {found} ({why})")
    output(sha=sha, base=found)
    return 0


def lines(path):
    return path.read_text(encoding="utf-8").splitlines() if path.exists() else []


def mutants(shard):
    number = shard.split("/")[0]
    result = Path(f"mutants-{number}.txt")
    diff = subprocess.run(
        ["git", "diff", f"{os.environ['BASE']}...{os.environ['SHA']}", "--", "crates/*/src/**"],
        check=True,
        capture_output=True,
        text=True,
        timeout=600,
    ).stdout
    if not diff:
        print("No source changes; nothing to mutate.")
        result.write_text("status nothing\n", encoding="utf-8")
        return 0
    Path("changes.diff").write_text(diff, encoding="utf-8")
    run = subprocess.Popen(
        [
            "cargo",
            "mutants",
            "--in-diff",
            "changes.diff",
            "--shard",
            shard,
            "--test-tool",
            "nextest",
            "--test-workspace",
            "true",
            "--jobs",
            "2",
            # A fixed limit: cargo-mutants times its baseline on the mutated
            # packages only, but each mutant runs the whole workspace (about
            # 200 s), two of them at once.
            "--timeout",
            "900",
            "--cargo-test-arg=--fail-fast",
            # A crate with no tests of its own would fail the baseline.
            "--cargo-test-arg=--no-tests=pass",
        ],
        start_new_session=True,
    )
    capped = False
    try:
        code = run.wait(timeout=float(os.environ["CAP_SECONDS"]))
    except subprocess.TimeoutExpired:
        capped = True
        os.killpg(run.pid, signal.SIGINT)
        try:
            code = run.wait(timeout=60)
        except subprocess.TimeoutExpired:
            os.killpg(run.pid, signal.SIGKILL)
            code = run.wait()
    out = Path("mutants.out")
    survivors = [
        f"{kind} {line}" for kind in ("missed", "timeout") for line in lines(out / f"{kind}.txt")
    ]
    # 0 all caught, 2 missed, 3 timeouts: the run completed. Anything else
    # (1 usage, 4 the unmutated tests fail, ...) means the check did not happen.
    failed = not capped and code not in (0, 2, 3)
    if capped:
        done = sum(
            len(lines(out / f"{kind}.txt")) for kind in ("caught", "missed", "timeout", "unviable")
        )
        listed = out / "mutants.json"
        total = len(json.loads(listed.read_text(encoding="utf-8"))) if listed.exists() else "?"
        status = f"status capped {done} of {total}"
    else:
        status = f"status error {code}" if failed else "status complete"
    text = "".join(f"{line}\n" for line in [status, *survivors])
    result.write_text(text, encoding="utf-8")
    print(text, end="")
    return code if failed else 0


class Results:
    """What the jobs left behind, read from their artifacts."""

    def __init__(self, folder, needs):
        self.failed = {}
        self.repeats = {}
        self.survivors = []
        self.notes = []
        self.mutated = set()
        for leg, job in LEGS.items():
            if needs.get(job, {}).get("result", "skipped") == "skipped":
                continue
            suffix = "txt" if job == "mutants" else "log"
            found = list(folder.rglob(f"{leg}.{suffix}"))
            try:
                text = found[0].read_text(encoding="utf-8", errors="replace")
            except (IndexError, OSError):
                self.notes.append(f"could not read the result of {leg}")
                continue
            if job == "mutants":
                self.read_mutants(leg, text.splitlines())
            else:
                self.read_log(leg, text.splitlines())

    def read_mutants(self, leg, content):
        status = content[0] if content else ""
        if not status.startswith("status "):
            self.notes.append(f"could not read the result of {leg}")
            return
        if not status.startswith("status error "):
            self.mutated.add(leg)
        if status.startswith("status capped "):
            self.notes.append(f"{leg} stopped at its time cap after {status[14:]} mutants")
        if status.startswith("status error "):
            self.notes.append(f"{leg} did not finish: cargo-mutants exited {status[13:]}")
        self.survivors += content[1:]

    def read_log(self, leg, content):
        for index, line in enumerate(content):
            if iteration := ITERATION.search(line):
                self.repeats[leg] = max(int(iteration[1]), self.repeats.get(leg, 0))
            elif test := DOCTEST.match(line):
                self.failed.setdefault(f"{leg}: {test[1]}", [])
            elif test := FAILED.match(line):
                block = []
                for following in content[index + 1 :]:
                    if BLOCK_END.match(following):
                        break
                    if following.strip():
                        block.append(following)
                key = f"{leg}: {test[1]} {test[2]}"
                self.failed[key] = self.failed.get(key) or block[-25:]


def clean(text):
    return text.replace("@", f"@{ZERO_WIDTH}").replace("`", "'")


def fenced(content):
    return ["```", *(clean(line)[:300] for line in content), "```", ""]


def compose(results, needs, headline):
    prepare = needs["prepare"].get("outputs", {})
    sha = prepare.get("sha") or "unknown"
    server = f"https://github.com/{os.environ['GITHUB_REPOSITORY']}"
    text = [
        f"{headline} `{sha}`.",
        "",
        f"- Updated: {datetime.now(UTC):%Y-%m-%d %H:%M} UTC",
        f"- Run: {os.environ['RUN_URL']}",
        "- Jobs: " + ", ".join(f"{name} {job['result']}" for name, job in needs.items()),
    ]
    if prepare.get("base"):
        text.append(
            f"- Mutated: [changes since the base]({server}/compare/{prepare['base']}...{sha})"
        )
    if results.repeats:
        counts = ", ".join(f"{leg} {count}" for leg, count in sorted(results.repeats.items()))
        text.append(f"- Repeats that ran: {counts}")
    text.append("")
    if results.failed:
        text += ["Failing tests:", *fenced(list(results.failed)[:50])]
    elif any(job["result"] == "failure" for job in needs.values()):
        text += ["No failing test is named in the results; see the run.", ""]
    if results.survivors:
        text += [
            (
                "Mutants that survived or timed out (changed code that no test noticed; "
                "they do not make the night red):"
            ),
            *fenced(results.survivors[:60]),
        ]
        if len(results.survivors) > 60:
            text += [f"And {len(results.survivors) - 60} more in the run.", ""]
    if results.notes:
        text += [*(f"- {clean(note)}" for note in results.notes), ""]
    # The outputs come last and only whole ones, so the limit cuts off nothing else.
    body = "\n".join(text)
    for name, block in [item for item in results.failed.items() if item[1]][:8]:
        output = "\n".join([f"Output of {clean(name)}:", *fenced(block)])
        if len(body) + len(output) < LIMIT:
            body += f"\n{output}"
    return body


def find_issue():
    repo = os.environ["GITHUB_REPOSITORY"]
    found = [
        issue
        for issue in pages(
            f"repos/{repo}/issues?state=all&creator=github-actions%5Bbot%5D&per_page=100"
        )
        if "pull_request" not in issue
        and issue["user"]["login"] == BOT
        and MARK in (issue["body"] or "")
    ]
    return min(found, key=lambda issue: issue["number"], default=None)


def publish(body, red_or_survivors, folder):
    repo = os.environ["GITHUB_REPOSITORY"]
    issue = find_issue()
    message = folder / "comment.md"

    def send(method, path, text):
        message.write_text(text, encoding="utf-8")
        api("-X", method, f"repos/{repo}/{path}", "-F", f"body=@{message}")

    if not red_or_survivors:
        if os.environ["GITHUB_EVENT_NAME"] == "schedule" and issue and issue["state"] == "open":
            send("POST", f"issues/{issue['number']}/comments", body)
            api(
                "-X",
                "PATCH",
                f"repos/{repo}/issues/{issue['number']}",
                "-f",
                "state=closed",
                "-f",
                "state_reason=completed",
            )
        return
    if not issue:
        issue = api(
            "-X",
            "POST",
            f"repos/{repo}/issues",
            "-f",
            "title=Nightly CI",
            "-f",
            f"body={MARK}\nThe nightly run on gpullela/dev reports here, in one comment that "
            "is edited in place. A green scheduled night closes this issue.",
        ) | {"state": "open"}
    number = issue["number"]
    old = [
        comment["id"]
        for comment in pages(f"repos/{repo}/issues/{number}/comments?per_page=100")
        if comment["user"]["login"] == BOT and comment["body"].startswith(STATUS)
    ]
    if old and issue["state"] == "open":
        send("PATCH", f"issues/comments/{old[-1]}", f"{STATUS}\n{body}")
    else:
        send("POST", f"issues/{number}/comments", f"{STATUS}\n{body}")
    if issue["state"] != "open":
        api("-X", "PATCH", f"repos/{repo}/issues/{number}", "-f", "state=open")


def note_mutated(results, needs):
    """The next run's base: only once every shard's survivors have been read."""
    scheduled = os.environ["GITHUB_EVENT_NAME"] == "schedule"
    shards = {leg for leg, job in LEGS.items() if job == "mutants"}
    if scheduled and needs["mutants"]["result"] == "success" and results.mutated == shards:
        Path("mutated.txt").write_text(f"{needs['prepare']['outputs']['sha']}\n", encoding="utf-8")


def report():
    needs = json.loads(os.environ["NEEDS"])
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        try:
            gh(
                "run",
                "download",
                os.environ["GITHUB_RUN_ID"],
                "-R",
                os.environ["GITHUB_REPOSITORY"],
                "-p",
                "nightly-leg-*",
                "-D",
                str(folder / "legs"),
            )
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
            print(f"::warning::could not download the results: {error}")
        results = Results(folder / "legs", needs)
        red = [job for job in needs.values() if job["result"] not in ("success", "skipped")]
        if any(job["result"] == "failure" for job in red):
            headline = "Nightly failed on"
        elif red:
            headline = "Nightly was cancelled on"
        elif results.survivors:
            headline = "Nightly tests passed, but mutants survived on"
        else:
            headline = "All passed: green at"
        body = compose(results, needs, headline)
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            summary.write(body + "\n")
        # A run by hand that was only cancelled is no news for the issue.
        something = bool(
            results.survivors
            or any(job["result"] == "failure" for job in red)
            or (red and os.environ["GITHUB_EVENT_NAME"] == "schedule")
        )
        try:
            publish(body, something, folder)
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired, ValueError) as error:
            detail = getattr(error, "stderr", "") or error
            level = "error" if something else "warning"
            print(f"::{level}::could not write to the Nightly CI issue: {detail}")
            if something:
                return 1
        note_mutated(results, needs)
    return 0


def main(args):
    match args:
        case ["base", sha]:
            return base(sha)
        case ["mutants", shard]:
            return mutants(shard)
        case ["report"]:
            return report()
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
