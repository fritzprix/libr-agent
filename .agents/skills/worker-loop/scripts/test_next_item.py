#!/usr/bin/env python3
"""Tests for next_item: PR work first, then a free approved issue, else none."""
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import next_item
import worker_worktree


def pr(number, action):
    return {"number": number, "action": action, "reason": "r", "head": f"fix/x-{number}", "headSha": "sha",
            "base": "dev/0.9.x", "ciFailing": [], "url": f"u{number}"}


class NextItemTest(unittest.TestCase):
    def pick(self, prs, candidates, claims=None):
        with patch.object(next_item.issue_candidates, "list_candidates", return_value=(candidates, [])), \
             patch.object(next_item.worker_claims, "load_claims", return_value=claims or {}):
            return next_item.next_item("worker", prs)

    def test_pr_work_comes_before_issues(self):
        item = self.pick([pr(5, "wait-ci"), pr(7, "address-gatekeeper")], [{"number": 9, "ownerAnswer": None, "url": "u9"}])
        self.assertEqual((item["kind"], item["number"], item["action"]), ("pr", 7, "address-gatekeeper"))

    def test_gatekeeper_and_waiting_prs_are_skipped(self):
        others = [pr(1, "wait-owner"), pr(2, "blocked"), pr(3, "review"), pr(4, "escalate"),
                  pr(5, "wait-human"), pr(6, "wait-ci")]
        item = self.pick(others, [{"number": 9, "ownerAnswer": None, "url": "u9"}])
        self.assertEqual((item["kind"], item["number"]), ("issue", 9))

    def test_failed_lookup_is_reported_and_skipped(self):
        item = self.pick([{"number": 1, "action": "error", "reason": "HTTP 504"}, pr(2, "resolve-conflict")], [])
        self.assertEqual((item["number"], item["errors"]), (2, [{"number": 1, "reason": "HTTP 504"}]))

    def test_none_when_nothing_is_actionable(self):
        self.assertIsNone(self.pick([pr(5, "wait-ci")], []))


class EnsureWorktreeTest(unittest.TestCase):
    def git(self, cwd, *args):
        subprocess.run(["git", "-C", str(cwd), *args], check=True, capture_output=True)

    def test_creates_the_slot_worktree_once(self):
        with tempfile.TemporaryDirectory() as tmp:
            main = Path(tmp) / "repo"
            main.mkdir()
            self.git(main, "init", "-q")
            self.git(main, "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false",
                     "commit", "-q", "--allow-empty", "-m", "base")
            self.git(main, "update-ref", "refs/remotes/origin/dev/0.1.x", "HEAD")
            wt = Path(tmp) / "repo.worktrees" / "worker"
            self.assertEqual(worker_worktree.ensure(wt, main, "dev/0.1.x"), f"WT {wt}")
            self.assertTrue((wt / ".git").exists())
            (wt / "keep.txt").write_text("x")
            worker_worktree.ensure(wt, main, "dev/0.1.x")
            self.assertTrue((wt / "keep.txt").exists())


if __name__ == "__main__":
    unittest.main()
