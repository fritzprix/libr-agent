#!/usr/bin/env python3
"""Tests for review_queue and next_item.

CI fixtures in fixtures/ are real `gh pr view N --json statusCheckRollup`
output from this repository. On PRs the `Build` job is skipped, and opened,
synchronize, and other label events add runs where every job is skipped.
"""
import copy
import json
import unittest
from pathlib import Path
from unittest.mock import patch

import next_item
import review_queue

FIXTURES = Path(__file__).resolve().parent / "fixtures"
ME = "fritzprix"
HEAD = "2937839c345e8cc8ee512df98dff5d0d4f510aa6"
OLD = "ba0de919c8d21494b90ac31e3b151dfabe2422e7"
# PR 3122: the clean marker was posted at 11:45:13Z; CI started at 11:45:20Z.
CLEAN_AT = "2026-11-29T11:45:13Z"


def rollup(pr: int) -> list[dict]:
    return json.loads((FIXTURES / f"rollup_pr{pr}.json").read_text(encoding="utf-8"))


def marker(at: str, text: str, author: str = ME) -> dict:
    return {"author": {"login": author}, "authorAssociation": "OWNER", "createdAt": at,
            "body": f"<!-- {text} -->\n\nbody", "url": f"https://example.invalid/{at}"}


def plain(at: str, body: str = "Owner note.", author: str = ME, assoc: str = "OWNER") -> dict:
    return {"author": {"login": author}, "authorAssociation": assoc, "createdAt": at, "body": body}


def cr(at, head, rnd=1, base="dev/0.9.x"):
    return marker(at, f"gatekeeper-loop: round={rnd} verdict=changes-requested head={head} base={base}")


def clean(at, head, base="dev/0.9.x"):
    return marker(at, f"gatekeeper-loop: verdict=clean head={head} base={base}")


def approve(at, head, rnd=2, base="dev/0.9.x"):
    return marker(at, f"gatekeeper-loop: round={rnd} verdict=approve head={head} base={base}")


def response(at, rnd, lines=""):
    c = marker(at, f"worker-loop: response round={rnd} head={HEAD}")
    c["body"] += "\n" + lines
    return c


def pr(comments=(), checks=None, labels=(), base="dev/0.9.x", mergeable="MERGEABLE", files=("src/a.ts",)):
    return {
        "number": 3122, "title": "PR", "url": "https://example.invalid/pr/3122", "body": "Fixes #1",
        "headRefName": "fix/x-1", "headRefOid": HEAD, "baseRefName": base, "isDraft": False,
        "mergeable": mergeable, "statusCheckRollup": rollup(3122) if checks is None else checks,
        "comments": list(comments), "labels": [{"name": n} for n in labels],
        "files": [{"path": p} for p in files],
    }


def decide(data, blockers=()):
    return review_queue.decide(data, ME, list(blockers))


class CiResultTest(unittest.TestCase):
    def test_real_pr_rollups_with_skipped_build_are_green(self):
        for number, since in ((3122, CLEAN_AT), (3128, "2026-11-29T11:40:00Z"), (3119, "2026-11-29T10:45:00Z")):
            state, failing, pending = review_queue.ci_result(rollup(number), since)
            self.assertEqual((state, failing, pending), ("green", [], []), number)

    def test_only_all_skipped_runs_is_not_run(self):
        self.assertEqual(review_queue.ci_result(rollup(3133), None)[0], "not-run")

    def test_ci_from_before_the_clean_marker_does_not_count(self):
        self.assertEqual(review_queue.ci_result(rollup(3122), "2026-11-29T12:00:00Z")[0], "not-run")

    def test_job_in_progress_is_pending(self):
        checks = rollup(3122)
        job = next(c for c in checks if c["name"] == "Test (windows-latest)")
        job.update(status="IN_PROGRESS", conclusion="")
        self.assertEqual(review_queue.ci_result(checks, CLEAN_AT), ("pending", [], ["Test (windows-latest)"]))

    def test_failed_job_is_failing(self):
        checks = rollup(3122)
        next(c for c in checks if c["name"] == "Test (macos-15)")["conclusion"] = "FAILURE"
        self.assertEqual(review_queue.ci_result(checks, CLEAN_AT)[:2], ("failing", ["Test (macos-15)"]))

    def test_no_checks_is_not_run(self):
        self.assertEqual(review_queue.ci_result([], None)[0], "not-run")


class DecideTest(unittest.TestCase):
    def test_never_reviewed(self):
        self.assertEqual(decide(pr())[0], "review")

    def test_clean_at_head_and_green_ci_is_approve(self):
        comments = [cr("2026-11-29T09:15:56Z", OLD, 2), response("2026-11-29T11:22:43Z", 2),
                    clean(CLEAN_AT, HEAD)]
        self.assertEqual(decide(pr(comments))[0], "approve")

    def test_clean_at_head_and_pending_ci_waits(self):
        checks = rollup(3122)
        next(c for c in checks if c["name"] == "Test (macos-15)").update(status="QUEUED", conclusion="")
        self.assertEqual(decide(pr([clean(CLEAN_AT, HEAD)], checks))[0], "wait-ci")

    def test_clean_at_head_and_failing_ci_is_the_workers(self):
        checks = rollup(3122)
        next(c for c in checks if c["name"] == "Test (ubuntu-latest)")["conclusion"] = "FAILURE"
        self.assertEqual(decide(pr([clean(CLEAN_AT, HEAD)], checks))[0], "wait-worker")

    def test_clean_without_ci_waits(self):
        self.assertEqual(decide(pr([clean(CLEAN_AT, HEAD)], rollup(3133)))[0], "wait-ci")

    def test_base_without_ci_is_never_approved(self):
        self.assertEqual(decide(pr([clean(CLEAN_AT, HEAD, "feat/base")], [], base="feat/base"))[0], "wait-ci")

    def test_clean_at_older_head_is_review(self):
        self.assertEqual(decide(pr([clean(CLEAN_AT, OLD)]))[0], "review")

    def test_changes_requested_without_response_waits_for_worker(self):
        self.assertEqual(decide(pr([cr("2026-11-29T09:00:00Z", HEAD)]))[0], "wait-worker")

    def test_worker_response_is_review(self):
        comments = [cr("2026-11-29T09:00:00Z", HEAD), response("2026-11-29T10:00:00Z", 1)]
        self.assertEqual(decide(pr(comments))[0], "review")

    def test_approved_at_head_waits_for_human(self):
        comments = [clean(CLEAN_AT, HEAD), approve("2026-11-29T12:51:00Z", HEAD)]
        self.assertEqual(decide(pr(comments)), ("wait-human", "approved at the head; a human merges"))

    def test_base_change_after_approve_is_review(self):
        comments = [approve("2026-11-29T12:51:00Z", HEAD, base="dev/0.8.x")]
        self.assertEqual(decide(pr(comments))[0], "review")

    def test_new_head_after_approve_is_review(self):
        self.assertEqual(decide(pr([approve("2026-11-29T12:51:00Z", OLD)]))[0], "review")

    def test_escalated_label_waits_for_human(self):
        comments = [marker("2026-11-29T09:00:00Z", f"gatekeeper-loop: round=5 verdict=escalate head={HEAD}")]
        self.assertEqual(decide(pr(comments, labels=["gatekeeper:escalated"]))[0], "wait-human")
        self.assertEqual(decide(pr(comments))[0], "review")

    def test_needs_owner_waits_for_owner(self):
        comments = [cr("2026-11-29T09:00:00Z", HEAD), plain("2026-11-29T10:00:00Z")]
        self.assertEqual(decide(pr(comments, labels=["needs-owner"]))[0], "wait-owner")

    def test_open_blocker_and_conflict(self):
        self.assertEqual(decide(pr(), blockers=[9])[0], "blocked")
        self.assertEqual(decide(pr(mergeable="CONFLICTING"))[0], "wait-worker")

    def test_owner_comment_after_last_marker_is_review(self):
        comments = [cr("2026-11-29T09:00:00Z", HEAD), plain("2026-11-29T10:00:00Z")]
        self.assertEqual(decide(pr(comments))[0], "review")

    def test_owner_comment_before_last_marker_and_worker_reply_do_not_trigger(self):
        comments = [plain("2026-11-29T08:00:00Z"), cr("2026-11-29T09:00:00Z", HEAD),
                    marker("2026-11-29T10:00:00Z", "worker-loop: reply reply-to=IC_1"),
                    plain("2026-11-29T11:00:00Z", author="someone", assoc="NONE")]
        self.assertEqual(decide(pr(comments))[0], "wait-worker")

    def test_same_item_declined_twice_is_escalate(self):
        comments = [cr("2026-11-29T01:00:00Z", OLD, 1),
                    response("2026-11-29T02:00:00Z", 1, "- **G1.1** declined: out of scope"),
                    cr("2026-11-29T03:00:00Z", HEAD, 2),
                    response("2026-11-29T04:00:00Z", 2, "- **G1.1** declined: still out of scope\n- **G2.1** fixed")]
        self.assertEqual(decide(pr(comments)), ("escalate", "worker declined G1.1 twice"))

    def test_one_decline_is_review(self):
        comments = [cr("2026-11-29T01:00:00Z", HEAD, 1),
                    response("2026-11-29T02:00:00Z", 1, "- **G1.1** declined: out of scope")]
        self.assertEqual(decide(pr(comments))[0], "review")

    def test_declines_before_an_escalation_do_not_count_again(self):
        comments = [cr("2026-11-29T01:00:00Z", OLD, 1),
                    response("2026-11-29T02:00:00Z", 1, "- **G1.1** declined"),
                    cr("2026-11-29T03:00:00Z", OLD, 2),
                    response("2026-11-29T04:00:00Z", 2, "- **G1.1** declined"),
                    marker("2026-11-29T05:00:00Z", f"gatekeeper-loop: round=3 verdict=escalate head={OLD}"),
                    cr("2026-11-29T06:00:00Z", HEAD, 1),
                    response("2026-11-29T07:00:00Z", 1, "- **G1.1** declined")]
        self.assertEqual(decide(pr(comments))[0], "review")


def fake_gh_for(prs: dict, calls: list):
    def fake(*args):
        calls.append(args)
        if args[:2] == ("api", "user"):
            return ME + "\n"
        if args[:2] == ("pr", "list"):
            return json.dumps([{"number": n, "isDraft": False} for n in prs])
        if args[:2] == ("pr", "view"):
            data = prs[int(args[2])]
            if isinstance(data, Exception):
                raise data
            return json.dumps(data)
        if args[0] == "api" and "dependencies/blocked_by" in args[1]:
            return "[]"
        raise AssertionError(f"unexpected gh call {args}")
    return fake


class QueueTest(unittest.TestCase):
    def run_queue(self, prs):
        calls: list = []
        with patch.object(review_queue, "gh", fake_gh_for(prs, calls)):
            return review_queue.queue(), calls

    def test_queue_is_read_only_and_reports_every_pr(self):
        approved = pr([clean(CLEAN_AT, HEAD), approve("2026-11-29T12:51:00Z", HEAD)])
        ready = copy.deepcopy(pr([clean(CLEAN_AT, HEAD)], files=(".agents/skills/worker-loop/SKILL.md",)))
        ready["number"] = 3128
        approved["number"] = 3119
        entries, calls = self.run_queue({3119: approved, 3128: ready})
        self.assertEqual([(e["number"], e["action"]) for e in entries], [(3119, "wait-human"), (3128, "approve")])
        self.assertTrue(entries[1]["loopSkill"])
        for call in calls:
            self.assertNotIn(call[:2], {("pr", "edit"), ("pr", "comment"), ("issue", "edit")})
            self.assertNotIn("-X", call)

    def test_one_failed_lookup_marks_only_that_pr(self):
        good = pr()
        good["number"] = 2
        entries, _ = self.run_queue({1: review_queue.GhError("HTTP 504"), 2: good})
        self.assertEqual([(e["number"], e["action"]) for e in entries], [(1, "error"), (2, "review")])

    def test_round_counts_verdicts_after_the_last_escalation(self):
        comments = [cr("2026-11-29T01:00:00Z", OLD, 1),
                    marker("2026-11-29T02:00:00Z", f"gatekeeper-loop: round=2 verdict=escalate head={OLD}"),
                    cr("2026-11-29T03:00:00Z", OLD, 1)]
        entries, _ = self.run_queue({3122: pr(comments)})
        self.assertEqual((entries[0]["round"], entries[0]["reviewedHead"]), (2, OLD))


class GhRetryTest(unittest.TestCase):
    def test_retries_then_succeeds_or_raises(self):
        class Result:
            def __init__(self, code):
                self.returncode, self.stdout, self.stderr = code, "ok", "HTTP 504"
        results = [Result(1), Result(1), Result(0)]
        with patch.object(review_queue.subprocess, "run", side_effect=lambda *a, **k: results.pop(0)):
            self.assertEqual(review_queue.gh("pr", "list", sleep=lambda s: None), "ok")
        results = [Result(1), Result(1), Result(1)]
        with patch.object(review_queue.subprocess, "run", side_effect=lambda *a, **k: results.pop(0)):
            with self.assertRaises(review_queue.GhError):
                review_queue.gh("pr", "list", sleep=lambda s: None)


class NextItemTest(unittest.TestCase):
    def entry(self, number, action):
        return {"number": number, "action": action, "reason": "r", "round": 1, "headSha": HEAD,
                "reviewedHead": None, "base": "dev/0.9.x", "loopSkill": False, "url": "u"}

    def test_pr_work_comes_before_issues(self):
        with patch.object(next_item.issue_validation, "next_issue", side_effect=AssertionError):
            item = next_item.next_item([self.entry(1, "wait-ci"), self.entry(2, "approve")])
        self.assertEqual((item["kind"], item["number"], item["action"]), ("pr", 2, "approve"))

    def test_issue_only_when_no_pr_needs_the_gatekeeper(self):
        issue = {"number": 50, "title": "Finding"}
        with patch.object(next_item.issue_validation, "next_issue", return_value=issue):
            item = next_item.next_item([self.entry(1, "wait-worker"), {"number": 3, "action": "error", "reason": "504"}])
        self.assertEqual(item, {"kind": "issue", "number": 50, "title": "Finding",
                                "errors": [{"number": 3, "reason": "504"}]})

    def test_none(self):
        with patch.object(next_item.issue_validation, "next_issue", return_value=None):
            self.assertEqual(next_item.next_item([]), {"kind": "none"})


if __name__ == "__main__":
    unittest.main()
