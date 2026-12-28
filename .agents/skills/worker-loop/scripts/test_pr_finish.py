#!/usr/bin/env python3
"""Tests for pr_finish.py: deterministic PR handoff gate before worker:done."""
import json
import unittest
from pathlib import Path

import pr_finish

HEAD = "2937839c345e8cc8ee512df98dff5d0d4f510aa6"
ANCESTOR = "ba0de919c8d21494b90ac31e3b151dfabe2422e7"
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


def check_run(workflow, name, conclusion="SUCCESS"):
    return {
        "__typename": "CheckRun",
        "workflowName": workflow,
        "name": name,
        "status": "COMPLETED",
        "conclusion": conclusion,
        "startedAt": "2026-12-28T10:00:00Z",
        "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/100/job/1",
    }


def verdict(kind="changes-requested", rnd=2, head=HEAD):
    return {
        "author": {"login": ME},
        "authorAssociation": "OWNER",
        "createdAt": "2026-12-28T10:00:00Z",
        "body": f"<!-- gatekeeper-loop: round={rnd} verdict={kind} head={head} base=dev/0.9.x -->\n\nFix G2.1",
        "url": "https://example.invalid/c/1",
    }


def fake_git_factory(head=HEAD, merges="", diff_files="", reuse_diff=""):
    def run_git(_wt, *args):
        if args == ("rev-parse", "HEAD"):
            return head
        if args[:2] == ("rev-list", "--merges"):
            return merges
        if args[:2] == ("diff", "--name-only") and "..." in args[2]:
            return diff_files
        if args[:2] == ("diff", "--name-only") and ".." in args[2]:
            return reuse_diff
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
            run_git=fake_git_factory(head=ANCESTOR, merges="deadbeef1234\n", diff_files="docs/a.md\n"),
            run_gh=fake_gh_factory(make_pr(), calls),
        )
        self.assertEqual(code, 1)
        self.assertTrue(any("does not match PR remote head" in m for m in msgs))
        self.assertTrue(any("merge commit" in m for m in msgs))
        self.assertFalse(any(c[:2] == ("pr", "edit") for c in calls))

    def test_requires_ui_snapshot_for_frontend_changes(self):
        calls = []
        code, msgs = pr_finish.finish_pr(
            3835,
            Path("."),
            run_git=fake_git_factory(diff_files="src/features/Chat.tsx\n"),
            run_gh=fake_gh_factory(make_pr(), calls),
        )
        self.assertEqual(code, 1)
        self.assertTrue(any("UI snapshot" in m for m in msgs))

    def test_allows_ui_snapshot_ancestor_reuse_when_ui_paths_unchanged(self):
        calls = []
        code, _ = pr_finish.finish_pr(
            3835,
            Path("."),
            reuse_ui_snapshot=ANCESTOR,
            run_git=fake_git_factory(diff_files="src/features/Chat.tsx\n", reuse_diff=""),
            check_ancestor=lambda _wt, anc, _h: anc == ANCESTOR,
            run_gh=fake_gh_factory(make_pr(), calls),
        )
        self.assertEqual(code, 0)
        self.assertIn(("pr", "edit", "3835", "--add-label", "worker:done"), calls)

    def test_rejects_ui_snapshot_ancestor_reuse_when_ui_paths_changed(self):
        calls = []
        code, msgs = pr_finish.finish_pr(
            3835,
            Path("."),
            reuse_ui_snapshot=ANCESTOR,
            run_git=fake_git_factory(diff_files="src/features/Chat.tsx\n", reuse_diff="src/features/Chat.tsx\n"),
            check_ancestor=lambda _wt, anc, _h: anc == ANCESTOR,
            run_gh=fake_gh_factory(make_pr(), calls),
        )
        self.assertEqual(code, 1)
        self.assertTrue(any("UI paths changed" in m for m in msgs))

    def test_requires_build_check_for_rust_changes_and_accepts_green_run(self):
        calls = []
        code, msgs = pr_finish.finish_pr(
            3835,
            Path("."),
            run_git=fake_git_factory(diff_files="src-tauri/src/lib.rs\n"),
            run_gh=fake_gh_factory(make_pr(), calls),
        )
        self.assertEqual(code, 1)
        self.assertTrue(any("Build check" in m for m in msgs))

        calls.clear()
        green = make_pr(checks=[check_run("Build check", "Check (windows-latest)", "SUCCESS")])
        code, _ = pr_finish.finish_pr(
            3835,
            Path("."),
            run_git=fake_git_factory(diff_files="src-tauri/src/lib.rs\n"),
            run_gh=fake_gh_factory(green, calls),
        )
        self.assertEqual(code, 0)

    def test_changes_requested_requires_response_and_posts_canonical_header(self):
        calls = []
        pr_data = make_pr(comments=[verdict("changes-requested", rnd=2)])
        code, msgs = pr_finish.finish_pr(
            3835,
            Path("."),
            run_git=fake_git_factory(diff_files="docs/a.md\n"),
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
            run_git=fake_git_factory(diff_files="docs/a.md\n"),
            run_gh=fake_gh_factory(pr_data, calls),
            post_comment=lambda n, body: posted.append((n, body)),
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(posted), 1)
        self.assertTrue(posted[0][1].startswith(f"<!-- worker-loop: response round=2 head={HEAD} -->\n\n- **G2.1**"))
        self.assertIn(("pr", "edit", "3835", "--add-label", "worker:done"), calls)


if __name__ == "__main__":
    unittest.main()
