#!/usr/bin/env python3
"""Tests for pr_finish.py: deterministic PR handoff gate before worker:done."""
import json
import unittest
from pathlib import Path

import pr_finish

HEAD = "2937839c345e8cc8ee512df98dff5d0d4f510aa6"
OTHER = "ba0de919c8d21494b90ac31e3b151dfabe2422e7"
ME = "owner"


def make_pr(comments=(), checks=(), head=HEAD, base="dev/0.9.x"):
    return {
        "number": 3835,
        "title": "PR",
        "url": "https://example.invalid/pr/3835",
        "body": "Fixes #1",
        "headRefName": "fix/x-1",
        "headRefOid": head,
        "baseRefName": base,
        "isDraft": False,
        "mergeable": "MERGEABLE",
        "statusCheckRollup": list(checks),
        "comments": list(comments),
        "labels": [],
    }


def verdict(kind="changes-requested", rnd=2, head=HEAD):
    return {
        "author": {"login": ME},
        "authorAssociation": "OWNER",
        "createdAt": "2026-12-28T10:00:00Z",
        "body": f"<!-- gatekeeper-loop: round={rnd} verdict={kind} head={head} base=dev/0.9.x -->\n\nFix G2.1",
        "url": "https://example.invalid/c/1",
    }


def fake_git_factory(head=HEAD, merges=""):
    def run_git(_wt, *args):
        if args == ("rev-parse", "HEAD"):
            return head
        if args[:2] == ("rev-list", "--merges"):
            return merges
        raise AssertionError(f"unexpected git args: {args}")

    return run_git


def fake_gh_factory(pr_data, calls):
    def run_gh(*args, **_kwargs):
        calls.append(args)
        if args[:2] == ("pr", "view"):
            return json.dumps(pr_data)
        if args[:2] == ("api", "user"):
            return ME
        if args[:2] == ("pr", "edit"):
            return ""
        raise AssertionError(f"unexpected gh args: {args}")

    return run_gh


class PrFinishTest(unittest.TestCase):
    def test_blocks_unpushed_head_and_merge_commits(self):
        calls = []
        code, msgs = pr_finish.finish_pr(
            3835,
            Path("."),
            run_git=fake_git_factory(head=OTHER, merges="deadbeef1234\n"),
            run_gh=fake_gh_factory(make_pr(), calls),
        )
        self.assertEqual(code, 1)
        self.assertTrue(any("does not match PR remote head" in m for m in msgs))
        self.assertTrue(any("merge commit" in m for m in msgs))
        self.assertFalse(any(c[:2] == ("pr", "edit") for c in calls))

    def test_ui_and_rust_changes_finish_without_snapshot_or_build_check_gates(self):
        # Snapshot and Build check requirements are judged by the worker and the gatekeeper,
        # not by pr_finish.py, so a handoff without those runs still adds worker:done.
        calls = []
        code, _ = pr_finish.finish_pr(
            3835,
            Path("."),
            run_git=fake_git_factory(),
            run_gh=fake_gh_factory(make_pr(), calls),
        )
        self.assertEqual(code, 0)
        self.assertIn(("pr", "edit", "3835", "--add-label", "worker:done"), calls)
        source = Path(pr_finish.__file__).read_text(encoding="utf-8")
        for flag in ("--reuse-ui-snapshot", "--ui-not-producible", "--reuse-build-check"):
            with self.subTest(flag=flag):
                self.assertNotIn(flag, source)

    def test_changes_requested_requires_response_and_posts_canonical_header(self):
        calls = []
        pr_data = make_pr(comments=[verdict("changes-requested", rnd=2)])
        code, msgs = pr_finish.finish_pr(
            3835,
            Path("."),
            run_git=fake_git_factory(),
            run_gh=fake_gh_factory(pr_data, calls),
        )
        self.assertEqual(code, 1)
        self.assertTrue(any("canonical response marker" in m for m in msgs))

        posted = []
        calls.clear()
        code, _ = pr_finish.finish_pr(
            3835,
            Path("."),
            response_body="<!-- worker-loop: address-gatekeeper -->\n\n- **G2.1** fixed in abc1234",
            run_git=fake_git_factory(),
            run_gh=fake_gh_factory(pr_data, calls),
            post_comment=lambda n, body: posted.append((n, body)),
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(posted), 1)
        self.assertTrue(posted[0][1].startswith(f"<!-- worker-loop: response round=2 head={HEAD} -->\n\n- **G2.1**"))
        self.assertIn(("pr", "edit", "3835", "--add-label", "worker:done"), calls)


if __name__ == "__main__":
    unittest.main()
