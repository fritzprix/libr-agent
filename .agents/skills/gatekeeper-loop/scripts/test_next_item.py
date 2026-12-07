#!/usr/bin/env python3
"""Tests for next_item: gatekeeper PR actions first, then an issue to validate, else none."""
import unittest
from unittest.mock import patch

import next_item


def pr(number, action):
    return {"number": number, "action": action, "reason": "r", "round": 1, "headSha": "sha", "reviewedHead": None,
            "base": "dev/0.9.x", "ciRan": False, "ciFailing": [], "url": f"u{number}"}


class NextItemTest(unittest.TestCase):
    def pick(self, prs, issue=None):
        with patch.object(next_item.issue_validation, "next_issue", return_value=issue):
            return next_item.next_item(prs)

    def test_pr_review_comes_before_issues(self):
        item = self.pick([pr(5, "wait-ci"), pr(7, "review")], {"number": 9, "title": "t"})
        self.assertEqual((item["kind"], item["number"], item["action"]), ("pr", 7, "review"))

    def test_worker_and_waiting_prs_are_skipped(self):
        others = [pr(1, "address-gatekeeper"), pr(2, "resolve-conflict"), pr(7, "fix-ci"), pr(3, "wait-owner"),
                  pr(4, "wait-human"), pr(5, "blocked"), pr(6, "wait-ci")]
        self.assertEqual(self.pick(others, {"number": 9, "title": "t"}), {"kind": "issue", "number": 9, "title": "t"})

    def test_failed_lookup_is_reported_and_skipped(self):
        item = self.pick([{"number": 1, "action": "error", "reason": "HTTP 504"}, pr(2, "escalate")])
        self.assertEqual((item["number"], item["errors"]), (2, [{"number": 1, "reason": "HTTP 504"}]))

    def test_none(self):
        self.assertEqual(self.pick([pr(5, "wait-ci")]), {"kind": "none"})


if __name__ == "__main__":
    unittest.main()
