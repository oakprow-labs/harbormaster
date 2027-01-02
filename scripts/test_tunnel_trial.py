import io
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

import tunnel_trial as tt


def board(tasks=None, notes=None):
    tasks, notes = tasks or {}, notes or []

    def ask(tool, args):
        if tool == "task_get":
            task = tasks.get(args["id"])
            return ("ok", task) if task else ("error", "no task")
        if tool == "note_search":
            return "ok", [n for n in notes if args["keyword"] in n["body"]]
        if tool == "task_list":
            return "ok", {"tasks": list(tasks.values())}
        raise AssertionError(tool)

    return ask


def entry(tool, args, outcome="ok", reply=None):
    return {"session": "trial-a", "tool": tool, "args": args, "outcome": outcome, "reply": reply}


def task(state, version=1, owner="trial-a", title="trial x"):
    return {"id": "t1", "title": title, "state": state, "owner": owner, "version": version}


NOTE = {"author": "trial-a", "kind": "handoff", "body": "trial mark-1"}


class Check(unittest.TestCase):
    def test_an_acknowledged_note_that_is_gone_fails(self):
        records = [entry("note_add", NOTE, reply={"id": "n1"})]
        self.assertEqual(len(tt.check(records, board())), 1)
        self.assertEqual(tt.check(records, board(notes=[{"id": "n1", "body": "trial mark-1"}])), [])

    def test_a_note_stored_twice_fails(self):
        two = [{"id": "n1", "body": "trial mark-1"}, {"id": "n2", "body": "trial mark-1"}]
        for outcome in ("ok", "none"):
            self.assertEqual(len(tt.check([entry("note_add", NOTE, outcome, {"id": "n1"})], board(notes=two))), 1)

    def test_an_acknowledged_finish_must_be_on_the_board(self):
        records = [entry("task_done", {"id": "t1", "owner": "trial-a", "version": 1}, reply={"state": "done"})]
        self.assertEqual(len(tt.check(records, board({"t1": task("claimed")}))), 1)
        self.assertEqual(tt.check(records, board({"t1": task("done")})), [])

    def test_an_acknowledged_claim_must_not_be_lost(self):
        records = [entry("task_claim", {"id": "t1", "owner": "trial-a"}, reply={"version": 1})]
        self.assertEqual(len(tt.check(records, board({"t1": task("open", 0, None)}))), 1)
        self.assertEqual(len(tt.check(records, board({"t1": task("claimed", 1, "trial-b")}))), 1)
        self.assertEqual(tt.check(records, board({"t1": task("claimed")})), [])
        self.assertEqual(tt.check(records, board({"t1": task("claimed", 2, "trial-b")})), [])

    def test_an_acknowledged_renewal_must_not_be_lost(self):
        renew = {"id": "t1", "owner": "trial-a", "version": 1}
        records = [entry("task_renew", renew, reply={"lease_until": until}) for until in (500, 900)]

        def fails(**changes):
            return len(tt.check(records, board({"t1": task("claimed") | changes})))

        self.assertEqual(fails(lease_until=899), 1)
        self.assertEqual(fails(lease_until=900), 0)
        self.assertEqual(fails(lease_until=901), 0)
        self.assertEqual(fails(lease_until=100, version=2), 0)
        self.assertEqual(fails(lease_until=None, state="done"), 0)

    def test_a_renewal_followed_by_an_unanswered_one_may_have_any_lease(self):
        renew = {"id": "t1", "owner": "trial-a", "version": 1}
        records = [entry("task_renew", renew, reply={"lease_until": 900}), entry("task_renew", renew, "none")]
        self.assertEqual(tt.check(records, board({"t1": task("claimed") | {"lease_until": 100}})), [])

    def test_an_acknowledged_release_must_not_be_lost(self):
        records = [entry("task_release", {"id": "t1", "owner": "trial-a", "version": 1}, reply={"state": "open"})]
        self.assertEqual(len(tt.check(records, board({"t1": task("claimed", 1)}))), 1)
        self.assertEqual(tt.check(records, board({"t1": task("open", 2, None)})), [])

    def test_an_acknowledged_task_must_exist(self):
        records = [entry("task_create", {"title": "trial x"}, reply={"id": "t1"})]
        self.assertEqual(len(tt.check(records, board())), 1)
        self.assertEqual(tt.check(records, board({"t1": task("open")})), [])

    def test_an_unanswered_write_may_be_there_or_not(self):
        records = [
            entry("note_add", NOTE, "none"),
            entry("task_done", {"id": "t1", "owner": "trial-a", "version": 1}, "none"),
        ]
        self.assertEqual(tt.check(records, board({"t1": task("claimed")})), [])


class Guard(unittest.TestCase):
    def test_a_board_with_other_tasks_is_refused(self):
        with self.assertRaises(tt.NotThrowaway):
            tt.require_throwaway(board({"t1": task("open", title="fix the build")}))
        tt.require_throwaway(board({"t1": task("open", title="trial x")}))
        tt.require_throwaway(board())

    def test_the_trial_mark_is_a_whole_word(self):
        with self.assertRaises(tt.NotThrowaway):
            tt.require_throwaway(board({"t1": task("open", title="trials of the new pump")}))


class LinkErrors(unittest.TestCase):
    def test_every_way_the_link_fails_counts_as_a_link_error(self):
        for message in [
            "cannot reach harbormaster at 127.0.0.1:7879: Connection refused",
            "harbormaster did not answer claim_task within 30s. Look before repeating it.",
            "the server closed the connection",
            "io: Connection reset by peer",
        ]:
            self.assertTrue(tt.is_link_error("error", message), message)
        self.assertTrue(tt.is_link_error("none", "harbormaster-mcp gave no reply"))
        self.assertFalse(tt.is_link_error("error", REFUSED[1]))
        self.assertFalse(tt.is_link_error("ok", {}))


class FakeSession(tt.Session):
    def __init__(self, answer, name, record):
        self.answer, self.name, self.record = answer, name, record

    def call(self, tool, args, record=True):
        outcome, reply = self.answer(self.name, tool, args)
        if record:
            self.record(self.name, tool, args, outcome, reply)
        return outcome, reply

    def kill(self):
        self.answer.calls.append(f"kill {self.name}")

    def close(self):
        pass


class Scripted:
    """A board that gives the answers listed for a session and tool, in turn, the last one for good."""

    def __init__(self, **answers):
        self.answers, self.calls = answers, []

    def __call__(self, session, tool, args):
        self.calls.append(f"{session} {tool}")
        for key in (f"{session[-1]}_{tool}", tool):
            if key in self.answers:
                left = self.answers[key]
                return left.pop(0) if len(left) > 1 else left[0]
        if tool == "task_list":
            return "ok", {"tasks": []}
        if tool == "note_search":
            return "ok", []
        raise AssertionError((session, tool))


REFUSED = ("error", "t1 is held by trial-a until 999")
LOST_LINK = ("error", "cannot reach harbormaster")
CREATED = [("ok", {"id": "t1"})]


def claimed(version):
    return "ok", {"version": version}


class Processes(unittest.TestCase):
    def test_closing_a_killed_session_closes_its_pipes(self):
        session = tt.Session(sys.executable, "-", "trial-a", lambda *_: None)
        session.kill()
        session.close()
        self.assertTrue(session.process.stdin.closed)
        self.assertTrue(session.process.stdout.closed)


class Wiring(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.record_path = Path(self.dir.name, "record.jsonl")

    def trial(self, answer, **options):
        trial = tt.Trial("mcp", "addr", self.record_path, settle=0, **options)
        trial.session = lambda name: FakeSession(answer, name, trial.record)
        return trial

    def failures(self, step, answer, **options):
        trial = self.trial(answer, **options)
        with redirect_stdout(io.StringIO()):
            trial.run(step)
        return " ".join(trial.failures)

    def main(self, answer, *steps):
        def session(mcp, addr, name, record):
            return FakeSession(answer, name, record)

        argv = ["tunnel_trial.py", "--addr", "addr", "--record", str(self.record_path), *steps]
        with mock.patch.object(tt, "Session", session), mock.patch("sys.argv", argv):
            with redirect_stdout(io.StringIO()):
                return tt.main()

    def cut_step(self, step, answer):
        return self.failures(step, answer, cut=lambda: None, restore=lambda: None)

    def test_basic_wants_the_second_claim_and_the_late_finish_refused(self):
        def answer(**changes):
            answers = dict(
                task_create=CREATED,
                a_task_claim=[claimed(1)],
                b_task_claim=[REFUSED, claimed(2)],
                task_renew=[("ok", {"lease_until": 900})],
                note_add=[("ok", {"id": "n1"})],
                b_note_search=[("ok", [{"body": "trial handoff"}])],
                a_task_done=[("ok", {"state": "done"}), REFUSED],
                b_task_done=[("ok", {"state": "done"})],
                task_release=[("ok", {"state": "open"})],
                task_get=[("ok", task("done"))],
            )
            return Scripted(**answers | changes)

        self.assertNotIn("should", self.failures("basic", answer()))
        twice = answer(b_task_claim=[claimed(2)])
        self.assertIn("task_claim should be refused", self.failures("basic", twice))
        late = answer(a_task_done=[("ok", {"state": "done"})])
        self.assertIn("task_done should be refused", self.failures("basic", late))

    def test_cut_finish_wants_a_second_finish_refused(self):
        answer = Scripted(
            task_create=CREATED,
            task_claim=[claimed(1)],
            task_done=[LOST_LINK, ("ok", {"state": "done"})],
            task_get=[("ok", task("done"))],
        )
        self.assertIn("task_done should be refused", self.cut_step("cut-finish", answer))

    def test_the_killed_step_kills_the_session_before_the_takeover(self):
        answer = Scripted(
            task_create=CREATED,
            a_task_claim=[claimed(1)],
            b_task_claim=[REFUSED, claimed(2)],
            a_task_done=[REFUSED],
            a_note_add=[REFUSED],
            b_task_done=[("ok", {"state": "done"})],
            task_get=[("ok", task("done"))],
        )
        self.failures("killed", answer, ttl=0)
        calls = answer.calls
        self.assertLess(calls.index("trial/a task_claim"), calls.index("kill trial/a"))
        self.assertLess(calls.index("kill trial/a"), calls.index("trial/b task_claim"))

    def test_a_cut_that_the_call_got_through_fails_the_step(self):
        answer = Scripted(task_create=CREATED, task_claim=[claimed(1)], note_add=[("ok", {"id": "n1"})])
        self.assertIn("the cut did not take", self.cut_step("cut-note", answer))

    def test_a_late_write_is_waited_for_after_the_restore(self):
        events = []
        answer = Scripted(task_create=CREATED, task_claim=[claimed(1)], note_add=[LOST_LINK])
        trial = self.trial(answer, cut=lambda: None, restore=lambda: events.append("restore"))
        trial.settle = 7
        trial.cut_note = lambda a, b: (trial.call_over_a_cut_link(a, "note_add", NOTE), events.append("look"))
        with mock.patch.object(tt.time, "sleep", events.append), redirect_stdout(io.StringIO()):
            trial.run("cut-note")
        self.assertEqual(events, ["restore", 7, "look"])

    def test_a_note_that_reached_the_board_is_not_written_again(self):
        for found, writes in (([{"body": "another"}], 1), ([], 2)):
            answer = Scripted(
                task_create=CREATED,
                task_claim=[claimed(1)],
                note_add=[LOST_LINK, ("ok", {"id": "n1"})],
                note_search=[("ok", found)],
                task_done=[("ok", {"state": "done"})],
                task_get=[("ok", task("done"))],
            )
            self.cut_step("cut-note", answer)
            self.assertEqual(answer.calls.count("trial/a note_add"), writes)

    def test_each_call_goes_to_the_record_file(self):
        trial = self.trial(Scripted(note_add=[("ok", {"id": "n1"})]))
        trial.basic = lambda a, b: a.must("note_add", NOTE)
        for _ in range(2):
            trial.run("basic")
        written = [json.loads(line) for line in self.record_path.read_text().splitlines()]
        self.assertEqual([(r["session"], r["tool"], r["reply"]) for r in written], [("trial/a", "note_add", {"id": "n1"})] * 2)

    def test_all_runs_every_step(self):
        ran = []
        with mock.patch.object(tt.Trial, "run", lambda trial, step: ran.append(step)):
            self.assertEqual(self.main(Scripted(), "all"), 0)
        self.assertEqual(ran, ["basic", "killed", "cut-claim", "cut-note", "cut-finish", "sleep"])

    def test_cut_and_restore_are_only_taken_together(self):
        for option in ("--cut", "--restore"):
            with mock.patch.object(tt.Trial, "run", lambda *_: None), redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit):
                    self.main(Scripted(), "basic", option, "true")

    def test_a_step_on_a_board_with_other_tasks_writes_nothing(self):
        answer = Scripted(task_list=[("ok", {"tasks": [task("open", title="fix the build")]})])
        with self.assertRaises(tt.NotThrowaway):
            self.trial(answer).run("basic")
        self.assertEqual(answer.calls, ["trial/check task_list"])
        self.assertEqual(self.main(answer, "basic"), 2)

    def test_the_check_step_fails_on_a_lost_write(self):
        self.record_path.write_text(json.dumps(entry("note_add", NOTE, reply={"id": "n1"})) + "\n")
        self.assertIn("is gone", self.failures("check", Scripted()))
        self.assertEqual(self.main(Scripted(), "check"), 1)
        kept = Scripted(note_search=[("ok", [{"body": NOTE["body"]}])])
        self.assertEqual(self.main(kept, "check"), 0)

    def test_a_step_checks_the_board_at_its_end(self):
        trial = self.trial(Scripted(note_add=[("ok", {"id": "n1"})]))
        trial.basic = lambda a, b: a.must("note_add", NOTE)
        trial.run("basic")
        self.assertIn("is gone", " ".join(trial.failures))

    def test_refused_wants_a_refusal_from_the_server(self):
        for reply in [("ok", {}), ("none", "no reply"), LOST_LINK]:
            session = FakeSession(Scripted(task_done=[reply]), "trial-a", lambda *_: None)
            with self.assertRaises(tt.StepFailed):
                session.refused("task_done", {})
        session = FakeSession(Scripted(task_done=[REFUSED]), "trial-a", lambda *_: None)
        self.assertEqual(session.refused("task_done", {}), REFUSED[1])

    def test_a_killed_session_taken_over_before_the_lease_ends_fails(self):
        answer = Scripted(
            task_create=CREATED,
            a_task_claim=[claimed(1)],
            b_task_claim=[REFUSED, claimed(2)],
            a_task_done=[REFUSED],
            a_note_add=[REFUSED],
            b_task_done=[("ok", {"state": "done"})],
        )
        self.assertIn("before the 60s lease ended", self.failures("killed", answer, ttl=60))

    def test_a_sleep_shorter_than_the_lease_fails(self):
        answer = Scripted(task_create=CREATED, task_claim=[claimed(1)])
        self.assertIn("away for only", self.failures("sleep", answer, ttl=60, cut=lambda: None, restore=lambda: None))

    def test_a_claim_over_a_cut_link_taken_over_before_the_lease_ends_fails(self):
        for taker in ({"b_task_claim": [claimed(2)]}, {"b_task_claim": [REFUSED]}):
            answer = Scripted(
                task_create=CREATED,
                a_task_claim=[LOST_LINK, claimed(2)],
                task_get=[("ok", task("claimed"))],
                task_done=[("ok", {"state": "done"})],
                **taker,
            )
            failures = self.failures("cut-claim", answer, ttl=60, cut=lambda: None, restore=lambda: None)
            self.assertIn("before the 60s lease ended", failures)


class Relay:
    """A TCP forwarder that can be cut: `hold` keeps bytes back until restored, `drop` loses them."""

    def __init__(self, port):
        self.target, self.pairs = port, []
        self.flowing = threading.Event()
        self.flowing.set()
        self.mute_after, self.muted = None, set()
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.addr = "127.0.0.1:%d" % self.listener.getsockname()[1]
        threading.Thread(target=self.accept, daemon=True).start()

    def accept(self):
        while True:
            try:
                near, _ = self.listener.accept()
            except OSError:
                return
            far = socket.create_connection(("127.0.0.1", self.target))
            self.pairs.append((near, far))
            for src, dst in ((near, far), (far, near)):
                threading.Thread(target=self.pipe, args=(src, dst), daemon=True).start()

    def pipe(self, src, dst):
        try:
            while data := src.recv(4096):
                self.flowing.wait()
                if src in self.muted:
                    continue
                if self.mute_after and self.mute_after in data:
                    self.muted.add(dst)
                dst.sendall(data)
            dst.shutdown(socket.SHUT_WR)
        except OSError:
            pass

    def hold(self):
        self.flowing.clear()

    def resume(self):
        self.flowing.set()

    def drop(self):
        for pair in self.pairs:
            for s in pair:
                try:
                    s.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
                s.close()
        self.pairs.clear()
        self.flowing.set()

    def close(self):
        self.listener.close()
        self.drop()


BINARIES = os.environ.get("HARBORMASTER_BIN_DIR")


@unittest.skipUnless(BINARIES, "set HARBORMASTER_BIN_DIR to run against built binaries")
class AgainstAServer(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        probe = socket.create_server(("127.0.0.1", 0))
        port = probe.getsockname()[1]
        probe.close()
        self.server = subprocess.Popen(
            [str(Path(BINARIES, "harbormaster")), f"turso://{self.dir.name}/trial.db", f"127.0.0.1:{port}"],
            stderr=subprocess.PIPE,
            text=True,
        )
        said = ""
        while "listening on " not in said and (line := self.server.stderr.readline()):
            said += line
        self.assertIn("listening", said)
        self.relay = Relay(port)
        self.trial = tt.Trial(
            str(Path(BINARIES, "harbormaster-mcp")), self.relay.addr, Path(self.dir.name, "record.jsonl"), ttl=4, settle=1
        )

    def tearDown(self):
        self.trial.close()
        self.relay.close()
        self.server.kill()
        self.server.wait()
        self.server.stderr.close()
        self.dir.cleanup()

    def run_step(self, step, cut=None, restore=None):
        self.trial.cut, self.trial.restore = cut, restore
        self.trial.run(step)
        self.assertEqual(self.trial.failures, [])

    def test_two_sessions_work_and_hand_over(self):
        self.run_step("basic")

    def test_a_killed_session_loses_its_task_after_the_lease(self):
        self.run_step("killed")

    def test_cut_while_claiming_with_the_request_lost(self):
        self.run_step("cut-claim", self.relay.hold, self.relay.drop)

    def test_cut_while_claiming_with_the_reply_lost(self):
        def lose_the_reply():
            self.relay.mute_after = b'"claim_task'

        def restore():
            self.relay.mute_after = None
            self.relay.drop()

        self.trial.ttl = 45  # longer than the 30 s the call takes to give up
        self.run_step("cut-claim", lose_the_reply, restore)
        claims = [r for r in map(json.loads, self.trial.record_path.read_text().splitlines()) if r["tool"] == "task_claim"]
        lost, second, *_, takeover = claims
        self.assertEqual((lost["outcome"], second["session"], second["outcome"]), ("error", "trial/b", "error"))
        self.assertIn("is held by trial/a", second["reply"])
        self.assertEqual(takeover["outcome"], "ok")
        lease_until = int(second["reply"].rsplit(" ", 1)[1])
        self.assertGreaterEqual(takeover["time"], lease_until)

    def test_cut_while_noting_with_the_request_delivered_late(self):
        self.run_step("cut-note", self.relay.hold, self.relay.resume)

    def test_cut_while_finishing_with_the_request_delivered_late(self):
        self.run_step("cut-finish", self.relay.hold, self.relay.resume)

    def test_cut_while_claiming_with_the_request_delivered_late(self):
        self.run_step("cut-claim", self.relay.hold, self.relay.resume)

    def test_a_cut_that_cuts_nothing_fails_the_step(self):
        self.trial.cut = self.trial.restore = lambda: None
        self.trial.run("cut-note")
        self.assertIn("answered", " ".join(self.trial.failures))

    def test_a_sleep_longer_than_the_lease(self):
        self.run_step("sleep", self.relay.hold, lambda: (time.sleep(5), self.relay.drop()))


if __name__ == "__main__":
    unittest.main()
