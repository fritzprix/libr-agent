#!/usr/bin/env python3
"""Shared setup for the worker-loop concurrency tests (test_concurrency_*.py).

Outcomes in those tests do not depend on timing: lease ages are set by editing
records, races assert only what must hold for every interleaving, and nothing
is retried. Real processes and real git repositories are used where the
behaviour lives there.
"""
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import lease
import lease_heartbeat
import tick_gate
import worker_slots
import worker_state
from worker_state import Owner

SCRIPTS = Path(__file__).resolve().parent
_IDENTITY_ENVS = (
    "WORKER_ID", "WORKER_LOOP_SESSION_ID", "CLAUDE_CODE_SESSION_ID", "WORKER_LOOP_HOLDER_PID",
    "WORKER_LOOP_TOKEN", "WORKER_LOOP_INHERITED_TOKEN",
)


def anon(name="a"):
    return Owner(f"anon:{name}", "anon")


def session(name="a"):
    return Owner(f"session:{name}", "session")


def live_session(name="a"):
    """A session whose process (this test) is alive."""
    return Owner(f"session:{name}", "session", os.getpid(), None, True)


class StateDirCase(unittest.TestCase):
    def setUp(self):
        # A heartbeat that a racer process started can still hold the record file
        # for a moment on Windows after it is signalled, so cleanup may not fail.
        self._tmp = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name).resolve()
        env = patch.dict(os.environ, {
            "LOOP_STATE_DIR": str(self.root),
            # The base sync gate runs real git; these tests are about leases
            # and slots, so the gate is skipped here (see test_tick_gate.py).
            tick_gate.loop_base.SKIP_SYNC_ENV: "1",
        })
        env.start()
        self.addCleanup(env.stop)
        for name in _IDENTITY_ENVS:
            os.environ.pop(name, None)
        lookup = patch.object(worker_state, "_process_info_lookup", lambda pid: None)
        lookup.start()
        self.addCleanup(lookup.stop)
        self.addCleanup(self._stop_heartbeats)

    def _stop_heartbeats(self):
        """Each acquire starts a heartbeat that outlives the test unless stopped."""
        try:
            workers = list(worker_slots.load_records())
        except worker_state.StateFileCorrupt:
            return  # corrupt-file tests leave the record file broken on purpose
        for worker in workers:
            lease_heartbeat.stop(worker)

    def age(self, worker, seconds):
        """Make a lease look `seconds` older: the one record holds it all."""
        def _age(records):
            record = records[worker]
            record["startedAt"] -= seconds
            record["renewedAt"] -= seconds
        worker_slots.update(_age)

    def set_state(self, worker, state):
        """Seed a slot record's durable fields, as a run or a crash left them."""
        def _seed(records):
            records.setdefault(worker, {}).update(state)
        worker_slots.update(_seed)

    def current(self, worker):
        return worker_slots.get_current(worker)

    def gate(self, *args, env=None):
        """tick_gate.py as a real process; return (exit code, stdout)."""
        full_env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1", **(env or {})}
        result = subprocess.run(
            [sys.executable, str(SCRIPTS / "tick_gate.py"), *args],
            capture_output=True, text=True, env=full_env,
        )
        return result.returncode, result.stdout + result.stderr
