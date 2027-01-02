#!/usr/bin/env python3
"""Tests for next_item: PR work first (minus claimed and branch-occupied PRs),
then a free approved issue, else none."""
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
    def pick(self, prs, candidates, claims=None, busy=None):
        with patch.object(next_item.issue_candidates, "list_candidates", return_value=(candidates, [])), \
             patch.object(next_item.worker_claims, "load_claims", return_value=claims or {}):
            return next_item.next_item("worker", prs, {} if busy is None else busy)

    def test_pr_work_comes_before_issues(self):
        item = self.pick([pr(5, "wait-ci"), pr(7, "address-gatekeeper")], [{"number": 9, "ownerAnswer": None, "url": "u9"}])
        self.assertEqual((item["kind"], item["number"], item["action"]), ("pr", 7, "address-gatekeeper"))

    def test_gatekeeper_and_waiting_prs_are_skipped(self):
        others = [pr(1, "wait-owner"), pr(2, "blocked"), pr(3, "review"), pr(4, "escalate"),
                  pr(5, "wait-human"), pr(6, "wait-ci")]
        item = self.pick(others, [{"number": 9, "ownerAnswer": None, "url": "u9"}])
        self.assertEqual((item["kind"], item["number"]), ("issue", 9))

    def test_failed_lookup_is_reported_and_skipped(self):
        item = self.pick([{"number": 1, "action": "error", "reason": "HTTP 504"}, pr(2, "fix-ci")], [])
        self.assertEqual((item["number"], item["errors"]), (2, [{"number": 1, "reason": "HTTP 504"}]))

    def test_none_when_nothing_is_actionable(self):
        self.assertIsNone(self.pick([pr(5, "wait-ci")], []))

    def test_occupied_branch_is_skipped_with_a_reason(self):
        item = self.pick([pr(7, "address-gatekeeper"), pr(8, "fix-ci")], [], busy={"fix/x-7": "worker"})
        self.assertEqual((item["kind"], item["number"]), ("pr", 8))
        skip = item["skipped"][0]
        self.assertEqual((skip["number"], skip["head"], skip["slot"]), (7, "fix/x-7", "worker"))
        self.assertIn("fix/x-7", skip["reason"])

    def test_busy_branch_of_another_pr_does_not_skip(self):
        item = self.pick([pr(7, "fix-ci")], [], busy={"fix/x-8": "worker-2"})
        self.assertEqual((item["kind"], item["number"]), ("pr", 7))
        self.assertNotIn("skipped", item)

    def test_all_prs_occupied_falls_through_to_an_issue(self):
        item = self.pick([pr(7, "address-gatekeeper")], [{"number": 9, "ownerAnswer": None, "url": "u9"}],
                         busy={"fix/x-7": "worker"})
        self.assertEqual((item["kind"], item["number"]), ("issue", 9))
        self.assertEqual([s["number"] for s in item["skipped"]], [7])

    def test_nothing_actionable_reports_the_skips(self):
        item = self.pick([pr(7, "address-gatekeeper")], [], busy={"fix/x-7": "worker"})
        self.assertEqual((item["kind"], [s["number"] for s in item["skipped"]]), ("none", [7]))

    def test_a_claimed_pr_is_not_also_reported_as_occupied(self):
        item = self.pick([pr(7, "fix-ci")], [], claims={"pr:7": {"worker": "worker-2", "at": 1}},
                         busy={"fix/x-7": "worker-2"})
        self.assertIsNone(item)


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
