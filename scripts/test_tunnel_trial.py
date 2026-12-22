import os
import socket
import subprocess
import tempfile
import threading
import time
import unittest
from pathlib import Path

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
        self.assertIn("listening", self.server.stderr.readline())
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

        self.run_step("cut-claim", lose_the_reply, restore)
        self.assertIn('"claimed"', self.trial.record_path.read_text())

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
