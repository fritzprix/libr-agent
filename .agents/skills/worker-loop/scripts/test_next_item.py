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
    return {"number": number, "nextAction": action, "url": f"u{number}"}


class NextItemTest(unittest.TestCase):
    def pick(self, prs, candidates):
        with patch.object(next_item.pr_status, "pr_summaries", return_value=prs), \
             patch.object(next_item.issue_candidates, "list_candidates", return_value=(candidates, [])):
            return next_item.next_item("worker")

    def test_pr_work_comes_before_issues(self):
        item = self.pick([pr(5, "wait-ci"), pr(7, "fix-ci")], [{"number": 9, "ownerAnswer": None, "url": "u9"}])
        self.assertEqual((item["kind"], item["number"], item["action"]), ("pr", 7, "fix-ci"))

    def test_waiting_prs_are_skipped_and_the_issue_is_returned(self):
        waits = [pr(1, "wait-owner"), pr(2, "wait-blocker"), pr(3, "wait-gatekeeper"),
                 pr(4, "wait-human"), pr(5, "wait-ci"), pr(6, "claimed"), pr(8, "report-lookup-error")]
        item = self.pick(waits, [{"number": 9, "ownerAnswer": None, "url": "u9"}])
        self.assertEqual((item["kind"], item["number"]), ("issue", 9))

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
