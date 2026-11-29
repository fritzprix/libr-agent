#!/usr/bin/env python3
"""Tests for loop_base against real temporary git repositories."""
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import loop_base


def git(cwd, *args):
    subprocess.run(["git", "-C", str(cwd), *args], check=True, capture_output=True, text=True)


class LoopBaseTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.remote = self.tmp / "remote.git"
        self.clone = self.tmp / "clone"
        self.other = self.tmp / "other"
        git(self.tmp, "init", "-q", "--bare", "-b", "dev/1.0", str(self.remote))
        git(self.tmp, "clone", "-q", str(self.remote), str(self.clone))
        for repo in (self.clone,):
            git(repo, "config", "user.email", "t@example.invalid")
            git(repo, "config", "user.name", "t")
            git(repo, "config", "commit.gpgsign", "false")
        git(self.clone, "switch", "-q", "-c", "dev/1.0")
        git(self.clone, "commit", "-q", "--allow-empty", "-m", "one")
        git(self.clone, "push", "-q", "origin", "dev/1.0")
        git(self.tmp, "clone", "-q", "-b", "dev/1.0", str(self.remote), str(self.other))
        git(self.other, "config", "user.email", "t@example.invalid")
        git(self.other, "config", "user.name", "t")
        git(self.other, "config", "commit.gpgsign", "false")
        self.env = patch.dict(os.environ, {"LOOP_STATE_DIR": str(self.tmp / "state")})
        self.env.start()

    def tearDown(self):
        self.env.stop()
        shutil.rmtree(self.tmp, ignore_errors=True)

    def push_remote_commit(self, message="two"):
        git(self.other, "commit", "-q", "--allow-empty", "-m", message)
        git(self.other, "push", "-q", "origin", "dev/1.0")

    def test_record_stores_launch_branch_once(self):
        self.assertEqual(loop_base.record("worker-loop", self.clone)["branch"], "dev/1.0")
        git(self.clone, "switch", "-q", "-c", "feature")
        self.assertEqual(loop_base.recorded("worker-loop")["branch"], "dev/1.0")

    def test_sync_fast_forwards(self):
        loop_base.record("gatekeeper-loop", self.clone)
        self.push_remote_commit()
        self.assertTrue(loop_base.sync("gatekeeper-loop").startswith("BASE dev/1.0 "))
        log = subprocess.run(["git", "-C", str(self.clone), "log", "-1", "--format=%s"],
                             capture_output=True, text=True).stdout.strip()
        self.assertEqual(log, "two")

    def test_sync_stops_when_it_cannot_fast_forward(self):
        loop_base.record("worker-loop", self.clone)
        git(self.clone, "commit", "-q", "--allow-empty", "-m", "local")
        self.push_remote_commit()
        with self.assertRaises(loop_base.SyncStopped):
            loop_base.sync("worker-loop")

    def test_sync_stops_on_another_branch(self):
        loop_base.record("worker-loop", self.clone)
        git(self.clone, "switch", "-q", "-c", "feature")
        with self.assertRaises(loop_base.SyncStopped):
            loop_base.sync("worker-loop")
        with patch.dict(os.environ, {loop_base.SKIP_SYNC_ENV: ""}):
            self.assertEqual(loop_base.gate_sync("worker-loop"), loop_base.EXIT_SYNC_STOPPED)

    def test_missing_record_is_an_error(self):
        with self.assertRaises(loop_base.BaseError):
            loop_base.sync("worker-loop")
        self.assertEqual(loop_base.gate_sync("worker-loop"), loop_base.EXIT_ERROR)

    def test_detached_head_cannot_be_recorded(self):
        git(self.clone, "switch", "-q", "--detach")
        with self.assertRaises(loop_base.BaseError):
            loop_base.record("worker-loop", self.clone)


if __name__ == "__main__":
    unittest.main()
