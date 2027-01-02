#!/usr/bin/env python3
"""Tries a board reached through a tunnel, with two sessions of harbormaster-mcp.

Use it on a throwaway board only: it writes tasks and notes that stay there.
See docs/TUNNEL.md.
"""

import argparse
import json
import queue
import subprocess
import sys
import threading
import time
import uuid
from pathlib import Path

STEPS = ["basic", "killed", "cut-claim", "cut-note", "cut-finish", "sleep"]
REPLY_LIMIT = 45
LONG_TTL = 3600
LINK_ERRORS = ("cannot reach harbormaster", "did not answer", "closed the connection", "io:")
CUT_PROMPT = {
    "cut-claim": "Cut the link now (freeze or kill ssh, or switch the network off).",
    "cut-note": "Cut the link now (freeze or kill ssh, or switch the network off).",
    "cut-finish": "Cut the link now (freeze or kill ssh, or switch the network off).",
    "sleep": "Put this PC to sleep, leave it for more than {ttl} seconds, then wake it.",
}
RESTORE_PROMPT = {
    "cut-claim": "Restore the link.",
    "cut-note": "Restore the link.",
    "cut-finish": "Restore the link.",
}


class NotThrowaway(Exception):
    pass


class StepFailed(Exception):
    pass


def is_link_error(outcome, reply):
    return outcome == "none" or (outcome == "error" and any(e in str(reply) for e in LINK_ERRORS))


def require_throwaway(ask):
    outcome, reply = ask("task_list", {})
    if outcome != "ok":
        raise StepFailed(f"cannot read the board: {reply}")
    others = [t["title"] for t in reply["tasks"] if not t["title"].startswith("trial ")]
    if others:
        raise NotThrowaway(
            f"this board has {len(others)} task(s) the trial did not make, such as {others[0]!r}: "
            "it is not a throwaway board"
        )


def check(records, ask):
    """What the board says against what was acknowledged. An unanswered write may be there or not."""
    failures = []

    def read(tool, args):
        outcome, reply = ask(tool, args)
        if outcome != "ok":
            failures.append(f"cannot check, {tool} {args}: {reply}")
            return None
        return reply

    leases = {}
    for record in records:
        tool, args, reply = record["tool"], record["args"], record["reply"]
        acknowledged = record["outcome"] == "ok"
        if tool == "note_add":
            found = read("note_search", {"keyword": args["body"]})
            if found is None:
                continue
            copies = sum(n["body"] == args["body"] for n in found)
            if copies > 1:
                failures.append(f"note {args['body']!r} is stored {copies} times")
            elif acknowledged and copies == 0:
                failures.append(f"note {args['body']!r} was acknowledged and is gone")
        elif tool == "task_renew":
            claim = (args["id"], args["version"])
            if acknowledged:
                leases[claim] = reply["lease_until"]
            else:
                leases.pop(claim, None)
        elif acknowledged and tool == "task_create":
            read("task_get", {"id": reply["id"]})
        elif acknowledged and tool in ("task_claim", "task_done", "task_fail", "task_release"):
            task = read("task_get", {"id": args["id"]})
            if task is None:
                continue
            state, version = task["state"], task["version"]
            if tool == "task_claim":
                holder_changed = version == reply["version"] and state == "claimed" and task["owner"] != args["owner"]
                lost = version < reply["version"] or holder_changed
            elif tool == "task_release":
                lost = version <= args["version"]
            else:
                lost = state != reply["state"]
            if lost:
                failures.append(f"{tool} of {args['id']} was acknowledged, but the board says {task}")
    for (task_id, version), until in leases.items():
        task = read("task_get", {"id": task_id})
        if task and task["state"] == "claimed" and task["version"] == version:
            if task["lease_until"] is not None and task["lease_until"] < until:
                failures.append(f"task_renew of {task_id} to {until} was acknowledged, but the board says {task}")
    return failures


def read_record(path):
    """The calls in the record file, and what is wrong with the rest of it."""
    try:
        lines = path.read_bytes().splitlines()
    except OSError as e:
        return [], [f"cannot read {path}: {e.strerror}"]
    records, broken = [], []
    for number, line in enumerate(lines, 1):
        try:
            record = json.loads(line)
        except ValueError:
            record = None
        if isinstance(record, dict) and {"tool", "args", "outcome", "reply"} <= record.keys():
            records.append(record)
        else:
            broken.append(f"{path} line {number}: not a whole record")
    return records, broken


class Session:
    """One `harbormaster-mcp` process, as a Claude Code session would run it."""

    def __init__(self, mcp, addr, name, record):
        self.name, self.record, self.sent = name, record, 0
        self.process = subprocess.Popen(
            [mcp, addr], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, encoding="utf-8"
        )
        self.replies = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.process.stdout:
            self.replies.put(json.loads(line))

    def call(self, tool, args, record=True):
        self.sent += 1
        request = {"jsonrpc": "2.0", "id": self.sent, "method": "tools/call", "params": {"name": tool, "arguments": args}}
        self.process.stdin.write(json.dumps(request) + "\n")
        self.process.stdin.flush()
        try:
            result = self.replies.get(timeout=REPLY_LIMIT)["result"]
        except queue.Empty:
            outcome, reply = "none", "harbormaster-mcp gave no reply"
        else:
            text = result["content"][0]["text"]
            outcome, reply = ("error", text) if result["isError"] else ("ok", json.loads(text))
        if record:
            self.record(self.name, tool, args, outcome, reply)
        return outcome, reply

    def must(self, tool, args):
        outcome, reply = self.call(tool, args)
        if outcome != "ok":
            raise StepFailed(f"{self.name}: {tool} should work: {reply}")
        return reply

    def refused(self, tool, args):
        outcome, reply = self.call(tool, args)
        if outcome == "ok" or is_link_error(outcome, reply):
            raise StepFailed(f"{self.name}: {tool} should be refused by the server: {reply}")
        return reply

    def kill(self):
        self.process.kill()
        self.process.wait()

    def close(self):
        try:
            self.process.stdin.close()
        except OSError:
            pass
        if self.process.poll() is None:
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.kill()
        self.process.stdout.close()


class Trial:
    def __init__(self, mcp, addr, record_path, ttl=120, settle=5, recover=120, cut=None, restore=None):
        self.mcp, self.addr, self.record_path = mcp, addr, Path(record_path)
        self.ttl, self.settle, self.recover = ttl, settle, recover
        self.cut, self.restore = cut, restore
        self.sessions, self.records, self.failures = [], [], []
        self.run_id = self.step = ""

    def session(self, name):
        session = Session(self.mcp, self.addr, name, self.record)
        self.sessions.append(session)
        return session

    def record(self, session, tool, args, outcome, reply):
        entry = {
            "time": int(time.time()),
            "step": self.step,
            "session": session,
            "tool": tool,
            "args": args,
            "outcome": outcome,
            "reply": reply,
        }
        self.records.append(entry)
        with self.record_path.open("a", encoding="utf-8") as out:
            out.write(json.dumps(entry) + "\n")

    def close(self):
        while self.sessions:
            self.sessions.pop().close()

    def say(self, text):
        print(f"  {text}", flush=True)

    def run(self, step):
        self.step, self.run_id = step, uuid.uuid4().hex[:8]
        self.records, self.failures = [], []
        try:
            reader = self.session("trial/check")

            def ask(tool, args):
                return reader.call(tool, args, record=False)

            if step == "check":
                records, broken = read_record(self.record_path)
                self.failures = check(records, ask) + broken
                self.say(f"checked {len(records)} recorded calls")
                return
            require_throwaway(ask)
            getattr(self, step.replace("-", "_"))(self.session("trial/a"), self.session("trial/b"))
            self.failures += check(self.records, ask)
        except StepFailed as e:
            self.failures.append(str(e))
        except OSError as e:
            self.failures.append(f"stopped, {self.mcp} or the record file failed: {e}")
        finally:
            self.close()

    def create(self, session, what):
        title = f"trial {self.step} {self.run_id} {what}"
        return session.must("task_create", {"title": title, "created_by": session.name})["id"]

    def claim(self, session, task, ttl=LONG_TTL):
        return session.must("task_claim", {"id": task, "owner": session.name, "ttl_seconds": ttl})["version"]

    def claim_after_lease(self, session, task):
        deadline = time.monotonic() + self.ttl + self.recover
        while True:
            outcome, reply = session.call("task_claim", {"id": task, "owner": session.name, "ttl_seconds": LONG_TTL})
            if outcome == "ok":
                return reply["version"]
            if time.monotonic() > deadline:
                raise StepFailed(f"{session.name} could not take {task} over: {reply}")
            time.sleep(1)

    def note(self, session, kind, what, task=None, version=None):
        args = {"author": session.name, "kind": kind, "body": f"trial {self.run_id} {what}"}
        if task:
            args.update(task=task, version=version)
        return args

    def held(self, session, task, version):
        return {"id": task, "owner": session.name, "version": version}

    def state(self, session, task):
        return session.must("task_get", {"id": task})

    def reach_all(self):
        """Waits until each session gets an answer again, and says how long that took.

        A session's first call after a dropped link can fail on its old connection."""
        start = time.monotonic()
        for session in self.sessions:
            self.reach(session)
        return time.monotonic() - start

    def reach(self, session):
        deadline = time.monotonic() + self.recover
        while True:
            outcome, reply = session.call("task_list", {}, record=False)
            if outcome == "ok":
                return
            if time.monotonic() > deadline:
                raise StepFailed(f"the board did not answer within {self.recover}s of the restore: {reply}")
            self.say(f"not back yet: {reply}")
            time.sleep(2)

    def interrupt(self, during):
        """Cuts the link, runs `during`, restores it and waits for the board."""
        if self.cut:
            self.cut()
        else:
            input(f"  {CUT_PROMPT[self.step].format(ttl=self.ttl)} Then press Enter. ")
        result = during()
        if self.restore:
            self.restore()
        elif self.step in RESTORE_PROMPT:
            input(f"  {RESTORE_PROMPT[self.step]} Then press Enter. ")
        return result

    def call_over_a_cut_link(self, session, tool, args):
        outcome, reply = self.interrupt(lambda: session.call(tool, args))
        self.say(f"{tool} during the cut: {outcome}: {reply}")
        self.say(f"the board answered {self.reach_all():.0f}s after the restore")
        time.sleep(self.settle)
        if not is_link_error(outcome, reply):
            raise StepFailed(f"the cut did not take: {tool} was answered, so nothing was tried")

    def basic(self, a, b):
        task = self.create(a, "shared")
        version = self.claim(a, task)
        b.refused("task_claim", {"id": task, "owner": b.name})
        a.must("task_renew", {**self.held(a, task, version), "ttl_seconds": LONG_TTL})
        a.must("note_add", self.note(a, "decision", "decision", task, version))
        own = self.create(a, "finished by a")
        a.must("task_done", self.held(a, own, self.claim(a, own)))
        a.must("note_add", self.note(a, "handoff", "handoff", task, version))
        a.must("task_release", self.held(a, task, version))
        if not b.must("note_search", {"keyword": f"trial {self.run_id} handoff"}):
            raise StepFailed("the second session does not find the handoff note")
        taken = self.claim(b, task)
        a.refused("task_done", self.held(a, task, version))
        b.must("task_done", self.held(b, task, taken))

    def killed(self, a, b):
        task = self.create(a, "held by a killed session")
        start = time.monotonic()
        version = self.claim(a, task, self.ttl)
        a.kill()
        b.refused("task_claim", {"id": task, "owner": b.name})
        self.say(f"session killed; waiting for its {self.ttl}s lease to end")
        taken = self.claim_after_lease(b, task)
        held = time.monotonic() - start
        self.say(f"taken over after {held:.0f}s")
        if held < self.ttl - 1:
            raise StepFailed(f"taken over after {held:.0f}s, before the {self.ttl}s lease ended")
        back = self.session(a.name)
        back.refused("task_done", self.held(back, task, version))
        back.refused("note_add", self.note(back, "observation", "late", task, version))
        b.must("task_done", self.held(b, task, taken))

    def cut_claim(self, a, b):
        task = self.create(a, "claimed over a cut link")
        start = time.monotonic()
        self.call_over_a_cut_link(a, "task_claim", {"id": task, "owner": a.name, "ttl_seconds": self.ttl})
        if self.state(a, task)["state"] != "claimed":
            self.say("the claim had not reached the board; claiming again")
            a.must("task_done", self.held(a, task, self.claim(a, task)))
            return
        self.say("the claim had reached the board; nobody has its version, so it waits for the lease")
        outcome, reply = b.call("task_claim", {"id": task, "owner": b.name, "ttl_seconds": LONG_TTL})
        if outcome != "ok":
            self.say(f"refused: {reply}")
            b, reply = a, {"version": self.claim_after_lease(a, task)}
        held = time.monotonic() - start
        if held < self.ttl - 1:
            raise StepFailed(f"taken over after {held:.0f}s, before the {self.ttl}s lease ended")
        b.must("task_done", self.held(b, task, reply["version"]))

    def cut_note(self, a, b):
        task = self.create(a, "noted over a cut link")
        version = self.claim(a, task)
        note = self.note(a, "observation", "during a cut", task, version)
        self.call_over_a_cut_link(a, "note_add", note)
        if b.must("note_search", {"keyword": note["body"]}):
            self.say("the note had reached the board; not writing it again")
        else:
            self.say("the note had not reached the board; writing it again")
            a.must("note_add", note)
        a.must("task_done", self.held(a, task, version))

    def cut_finish(self, a, b):
        task = self.create(a, "finished over a cut link")
        version = self.claim(a, task)
        self.call_over_a_cut_link(a, "task_done", self.held(a, task, version))
        if self.state(a, task)["state"] == "done":
            self.say("the finish had reached the board")
        else:
            self.say("the finish had not reached the board; finishing again")
            a.must("task_done", self.held(a, task, version))
        a.refused("task_done", self.held(a, task, version))

    def sleep(self, a, b):
        short = self.create(a, "lease ends during the sleep")
        short_version = self.claim(a, short, self.ttl)
        long = self.create(a, "lease outlasts the sleep")
        long_version = self.claim(a, long)
        start = time.time()
        self.interrupt(lambda: None)
        slept = time.time() - start
        if slept < self.ttl:
            raise StepFailed(f"away for only {slept:.0f}s, less than the {self.ttl}s lease: try again")
        self.say(f"away {slept:.0f}s; the board answered {self.reach_all():.0f}s later")
        a.refused("task_done", self.held(a, short, short_version))
        a.must("task_done", self.held(a, long, long_version))
        b.must("task_done", self.held(b, short, self.claim_after_lease(b, short)))


def shell(command):
    return lambda: subprocess.run(command, shell=True, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("steps", nargs="+", choices=[*STEPS, "all", "check"])
    parser.add_argument("--addr", required=True, help="the throwaway board, as ip:port")
    parser.add_argument("--mcp", default="harbormaster-mcp", help="path of harbormaster-mcp")
    parser.add_argument("--record", default="tunnel-trial.jsonl", help="where each call and its answer go")
    parser.add_argument("--ttl", type=int, default=120, help="seconds of the leases that are left to end")
    parser.add_argument("--recover", type=int, default=120, help="seconds the board may take to come back")
    parser.add_argument("--settle", type=int, default=5, help="seconds to wait for a late write")
    parser.add_argument("--cut", help="command that cuts the link, instead of asking you to")
    parser.add_argument("--restore", help="command that restores it")
    args = parser.parse_args()
    if bool(args.cut) != bool(args.restore):
        parser.error("--cut and --restore go together")

    failed = False
    for step in [s for name in args.steps for s in (STEPS if name == "all" else [name])]:
        print(f"{step}:", flush=True)
        trial = Trial(args.mcp, args.addr, args.record, args.ttl, args.settle, args.recover)
        if args.cut:
            trial.cut, trial.restore = shell(args.cut), shell(args.restore)
            if step == "sleep":
                trial.restore = lambda: (time.sleep(args.ttl + 5), shell(args.restore)())
        try:
            trial.run(step)
        except NotThrowaway as e:
            print(f"  refused: {e}")
            return 2
        for failure in trial.failures:
            print(f"  {failure}")
        print(f"{'FAIL' if trial.failures else 'PASS'} {step}", flush=True)
        failed = failed or bool(trial.failures)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
