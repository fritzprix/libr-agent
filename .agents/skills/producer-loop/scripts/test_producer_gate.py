#!/usr/bin/env python3
"""Tests for producer_gate."""
import contextlib
import io
import json
import os
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

import producer_gate  # first: it adds worker-loop/scripts to sys.path
import lease_heartbeat
import worker_slots
import worker_state

DAY = producer_gate.DEFAULT_PERIOD_SECONDS


class ProducerGateTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.state_dir = Path(self._tmp.name)
        self.state_file = self.state_dir / "state.json"
        # The gate holds the `producer` slot of the shared slots.json; keep it
        # inside the temp dir so tests never touch the real loop state (#3135).
        env = mock.patch.dict(os.environ, {
            "LOOP_STATE_DIR": str(self.state_dir / ".worker-loop"),
            producer_gate.loop_base.SKIP_SYNC_ENV: "1",
            # `--lock` starts a real heartbeat; keep leaked ones short.
            "WORKER_LOOP_HEARTBEAT_SECONDS": "0.2",
            "WORKER_LOOP_HEARTBEAT_MAX_SECONDS": "2",
        })
        env.start()
        self.addCleanup(env.stop)
        self.addCleanup(self._release_producer)

    def _release_producer(self):
        lease_heartbeat.stop(producer_gate.PRODUCER_SLOT)
        worker_slots.force_release_lease(producer_gate.PRODUCER_SLOT)

    def run_gate(self, *argv):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = producer_gate.main(["--state-file", str(self.state_file), *argv])
        return code, out.getvalue().strip()

    def write_state(self, state):
        self.state_file.write_text(json.dumps(state), encoding="utf-8")

    def test_never_run_tasks_are_due_in_task_order(self):
        self.assertEqual(producer_gate.select_due_task({}, time.time()), "security")

    def test_most_overdue_task_wins(self):
        now = 10 * DAY
        last_runs = {task: now - DAY for task in producer_gate.TASKS}
        last_runs["uiux"] = now - 3 * DAY
        last_runs["cleanup"] = now - 2 * DAY
        self.assertEqual(producer_gate.select_due_task({"lastRun": last_runs}, now), "uiux")

    def test_noop_when_nothing_is_due(self):
        now = int(time.time())
        self.write_state({"lastRun": {task: now for task in producer_gate.TASKS}})
        self.assertEqual(self.run_gate(), (producer_gate.EXIT_NOOP, "NOOP"))

    def test_period_override_in_state(self):
        now = 10 * DAY
        state = {"lastRun": {task: now - 2 * 3600 for task in producer_gate.TASKS}}
        self.assertIsNone(producer_gate.select_due_task(state, now))
        state["periods"] = {"e2e": 3600}
        self.assertEqual(producer_gate.select_due_task(state, now), "e2e")
        self.assertEqual(producer_gate.period_seconds(state, "security"), DAY)

    def test_invalid_period_override_falls_back_to_default(self):
        for bad in (0, -5, "1h", True, None):
            self.assertEqual(producer_gate.period_seconds({"periods": {"e2e": bad}}, "e2e"), DAY)

    def test_named_task_runs_even_when_not_due(self):
        now = int(time.time())
        self.write_state({"lastRun": {task: now for task in producer_gate.TASKS}})
        self.assertEqual(self.run_gate("--task", "doc-drift"), (producer_gate.EXIT_RUN, "RUN doc-drift"))

    def test_lock_acquire_busy_and_unlock(self):
        code, out = self.run_gate("--lock", "--pid", str(os.getpid()))
        self.assertEqual((code, out.splitlines()[-1]), (producer_gate.EXIT_RUN, "RUN security"))
        self.assertTrue(out.startswith("TOKEN "), out)
        self.assertTrue(worker_slots.is_live(producer_gate.PRODUCER_SLOT))
        self.assertEqual(self.run_gate(), (producer_gate.EXIT_BUSY, "BUSY (tick in progress)"))
        self.assertEqual(self.run_gate("--unlock"), (producer_gate.EXIT_RUN, "UNLOCKED"))
        self.assertFalse(worker_slots.is_live(producer_gate.PRODUCER_SLOT))

    def test_stale_lease_is_ignored(self):
        # A producer slot whose last run died silently: the TTL frees it, and a
        # new --lock takes it with a fresh token (#3135: the record is the lock).
        worker_slots.force_release_lease(producer_gate.PRODUCER_SLOT)
        def _age(records):
            records[producer_gate.PRODUCER_SLOT] = {
                "owner": "anon:dead", "scope": "anon", "token": "old",
                "startedAt": 0, "renewedAt": time.time() - (worker_state.LEASE_TTL_SECONDS + 10),
            }
        worker_slots.update(_age)
        self.assertEqual(self.run_gate("--lock")[1].splitlines()[-1], "RUN security")
        self.assertNotEqual(worker_slots.load_records()[producer_gate.PRODUCER_SLOT]["token"], "old")

    @unittest.skipIf(sys.platform == "win32", "lease liveness checks PIDs via /proc only on POSIX")
    def test_dead_pid_lease_is_ignored(self):
        def _seed(records):
            records[producer_gate.PRODUCER_SLOT] = {
                "owner": "session:dead", "scope": "session", "pid": 9999999, "pidBound": True,
                "token": "old", "startedAt": time.time(), "renewedAt": time.time(),
            }
        worker_slots.update(_seed)
        self.assertEqual(self.run_gate()[1].splitlines()[-1], "RUN security")

    def test_done_records_last_run_and_unlocks(self):
        self.run_gate("--lock")
        code, out = self.run_gate("--done", "security", "--unlock")
        self.assertEqual(code, producer_gate.EXIT_RUN)
        self.assertIn("DONE security", out)
        self.assertFalse(worker_slots.is_live(producer_gate.PRODUCER_SLOT))
        state = json.loads(self.state_file.read_text(encoding="utf-8"))
        self.assertAlmostEqual(state["lastRun"]["security"], time.time(), delta=5)
        self.assertEqual(self.run_gate()[1].splitlines()[-1], "RUN e2e")

    def test_state_path_uses_producer_loop_directory(self):
        self.assertEqual(producer_gate.default_state_path().parts[-2:], (".producer-loop", "state.json"))

    # --- base sync gate (setUp skips it; these tests re-enable it) ---

    def run_gate_with_sync(self, *argv):
        """run_gate with the sync-skip env removed; return (code, stderr)."""
        os.environ.pop(producer_gate.loop_base.SKIP_SYNC_ENV, None)
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code, _ = self.run_gate(*argv)
        return code, err.getvalue()

    def test_base_sync_stop_exits_5_without_taking_the_slot(self):
        stopped = producer_gate.loop_base.SyncStopped("dev/0.9.x cannot fast-forward")
        with mock.patch.object(producer_gate.loop_base, "sync", side_effect=stopped):
            code, err = self.run_gate_with_sync("--lock", "--pid", str(os.getpid()))
        self.assertEqual(code, producer_gate.loop_base.EXIT_SYNC_STOPPED)
        self.assertIn("cannot fast-forward", err)
        self.assertFalse(worker_slots.is_live(producer_gate.PRODUCER_SLOT))

    def test_base_error_exits_error_without_taking_the_slot(self):
        error = producer_gate.loop_base.BaseError("git fetch origin dev/0.9.x failed")
        with mock.patch.object(producer_gate.loop_base, "sync", side_effect=error):
            code, err = self.run_gate_with_sync("--lock", "--pid", str(os.getpid()))
        self.assertEqual(code, producer_gate.EXIT_ERROR)
        self.assertIn("git fetch", err)
        self.assertFalse(worker_slots.is_live(producer_gate.PRODUCER_SLOT))


if __name__ == "__main__":
    unittest.main()
