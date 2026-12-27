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
    return subprocess.run(["git", "-C", str(cwd), *args], check=True, capture_output=True, text=True).stdout.strip()


def configure(repo):
    git(repo, "config", "user.email", "t@example.invalid")
    git(repo, "config", "user.name", "t")
    git(repo, "config", "commit.gpgsign", "false")


class LoopBaseTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.remote = self.tmp / "remote.git"
        self.main = self.tmp / "main"
        self.other = self.tmp / "other"
        self.linked = self.tmp / "main.worktrees" / "worker"
        git(self.tmp, "init", "-q", "--bare", "-b", "dev/1.0", str(self.remote))
        git(self.tmp, "clone", "-q", str(self.remote), str(self.main))
        configure(self.main)
        git(self.main, "switch", "-q", "-c", "dev/1.0")
        git(self.main, "commit", "-q", "--allow-empty", "-m", "one")
        git(self.main, "push", "-q", "origin", "dev/1.0")
        git(self.main, "worktree", "add", "-q", "--detach", str(self.linked))
        git(self.tmp, "clone", "-q", "-b", "dev/1.0", str(self.remote), str(self.other))
        configure(self.other)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def push_remote_commit(self, message="two", files=None):
        if files:
            for rel, content in files.items():
                path = self.other / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(content, encoding="utf-8")
            git(self.other, "add", *files.keys())
            git(self.other, "commit", "-q", "-m", message)
        else:
            git(self.other, "commit", "-q", "--allow-empty", "-m", message)
        git(self.other, "push", "-q", "origin", "dev/1.0")

    def test_base_is_the_main_checkout_branch_from_any_worktree(self):
        branch, checkout = loop_base.base(self.linked)
        self.assertEqual(branch, "dev/1.0")
        self.assertTrue(os.path.samefile(checkout, self.main))
        self.assertEqual(loop_base.base(self.main)[0], "dev/1.0")

    def test_base_is_read_again_each_call(self):
        git(self.main, "switch", "-q", "-c", "dev/2.0")
        self.assertEqual(loop_base.base(self.linked)[0], "dev/2.0")

    def test_sync_fast_forwards_the_main_checkout(self):
        self.push_remote_commit()
        self.assertTrue(loop_base.sync(self.linked).startswith("BASE dev/1.0 "))
        self.assertEqual(git(self.main, "log", "-1", "--format=%s"), "two")

    def test_sync_stops_when_it_cannot_fast_forward(self):
        git(self.main, "commit", "-q", "--allow-empty", "-m", "local")
        self.push_remote_commit()
        with self.assertRaises(loop_base.SyncStopped):
            loop_base.sync(self.linked)
        self.assertEqual(git(self.main, "log", "-1", "--format=%s"), "local")

    def test_sync_dirty_checkout_stops_by_default(self):
        self.push_remote_commit("add pkg", files={"package.json": '{"version": "1"}\n'})
        loop_base.sync(self.linked)
        (self.main / "package.json").write_text('{"version": "dirty"}\n', encoding="utf-8")
        self.push_remote_commit("bump pkg", files={"package.json": '{"version": "2"}\n'})
        with self.assertRaises(loop_base.SyncStopped):
            loop_base.sync(self.linked)

    def test_sync_allow_dirty_continues_when_non_loop_skills_changed(self):
        self.push_remote_commit("add pkg", files={"package.json": '{"version": "1"}\n'})
        loop_base.sync(self.linked)
        (self.main / "package.json").write_text('{"version": "dirty"}\n', encoding="utf-8")
        self.push_remote_commit(
            "bump pkg and non-loop skill",
            files={
                "package.json": '{"version": "2"}\n',
                ".agents/skills/libragent-quality/SKILL.md": "updated\n",
            },
        )

        out = loop_base.sync(self.linked, allow_dirty_checkout=True)
        remote_sha = git(self.other, "rev-parse", "--short", "HEAD")
        self.assertIn(f"BASE dev/1.0 {remote_sha}", out)
        self.assertIn("main checkout dirty; continuing with origin/dev/1.0", out)
        # Main checkout dirty file is never touched, while origin/dev/1.0 is fetched.
        self.assertEqual((self.main / "package.json").read_text(encoding="utf-8"), '{"version": "dirty"}\n')
        self.assertEqual(git(self.linked, "rev-parse", "--short", "origin/dev/1.0"), remote_sha)

    def test_sync_allow_dirty_stops_when_loop_skills_changed(self):
        self.push_remote_commit("add pkg", files={"package.json": '{"version": "1"}\n'})
        loop_base.sync(self.linked)
        (self.main / "package.json").write_text('{"version": "dirty"}\n', encoding="utf-8")
        self.push_remote_commit(
            "update loop skill",
            files={
                "package.json": '{"version": "2"}\n',
                ".agents/skills/worker-loop/SKILL.md": "updated\n",
            },
        )
        with self.assertRaises(loop_base.SyncStopped) as ctx:
            loop_base.sync(self.linked, allow_dirty_checkout=True)
        self.assertIn("loop skills changed on origin/dev/1.0", str(ctx.exception))

    def test_sync_allow_dirty_stops_when_history_diverged(self):
        git(self.main, "commit", "-q", "--allow-empty", "-m", "local")
        self.push_remote_commit("remote")
        with self.assertRaises(loop_base.SyncStopped):
            loop_base.sync(self.linked, allow_dirty_checkout=True)

    def test_cli_sync_allow_dirty_flag(self):
        self.push_remote_commit("add pkg", files={"package.json": '{"version": "1"}\n'})
        loop_base.sync(self.linked)
        (self.main / "package.json").write_text('{"version": "dirty"}\n', encoding="utf-8")
        self.push_remote_commit("bump pkg", files={"package.json": '{"version": "2"}\n'})
        old = Path.cwd()
        os.chdir(self.linked)
        try:
            self.assertEqual(loop_base.main(["sync"]), loop_base.EXIT_SYNC_STOPPED)
            self.assertEqual(loop_base.main(["sync", "--allow-dirty"]), loop_base.EXIT_OK)
        finally:
            os.chdir(old)

    def test_detached_main_checkout_is_an_error(self):
        git(self.main, "switch", "-q", "--detach")
        with self.assertRaises(loop_base.BaseError):
            loop_base.base(self.linked)

    def test_gate_sync_exit_codes(self):
        git(self.main, "commit", "-q", "--allow-empty", "-m", "local")
        self.push_remote_commit()
        with patch.dict(os.environ, {loop_base.SKIP_SYNC_ENV: ""}):
            old = Path.cwd()
            os.chdir(self.linked)
            try:
                self.assertEqual(loop_base.gate_sync(), loop_base.EXIT_SYNC_STOPPED)
                git(self.main, "switch", "-q", "--detach")
                self.assertEqual(loop_base.gate_sync(), loop_base.EXIT_ERROR)
            finally:
                os.chdir(old)
        with patch.dict(os.environ, {loop_base.SKIP_SYNC_ENV: "1"}):
            self.assertIsNone(loop_base.gate_sync())


if __name__ == "__main__":
    unittest.main()
