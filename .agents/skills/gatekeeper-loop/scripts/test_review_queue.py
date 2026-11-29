#!/usr/bin/env python3
"""Tests for gatekeeper-loop review_queue status determination."""
from __future__ import annotations

import json
import unittest
from pathlib import Path
import sys
from unittest.mock import patch

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import review_queue
from review_queue import (
    ESCALATED_LABEL,
    PROTECTED_SKILL_PREFIXES,
    START_MARKER,
    classify,
    classify_sensitive_paths,
    determine_status,
    is_dev_base,
    is_rebased,
    last_gatekeeper_marker_at,
    latest_clean_marker,
    markers_at_head,
    owner_comments_after,
    parse_markers,
    posting_checks,
    rounds_since_restart,
    summarize,
    touches_human_only_paths,
)


def base_args(**over):
    args = dict(
        mergeable="MERGEABLE", head="head1", base="dev/0.9.x", last_verdict=None,
        worker_response=None, rounds_used=0, state_reviewed_head=None,
        state_pending_ci=False, has_open_findings=False, pending_checks=[], failing_checks=[],
        # Default assumes a passed macOS check so existing green-path tests stay valid (#3070).
        macos_ci_passed=True,
    )
    args.update(over)
    return args


class DetermineStatusTests(unittest.TestCase):
    def test_conflict_is_wait_worker(self) -> None:
        status = determine_status(
            mergeable="CONFLICTING",
            head="head1",
            base="dev/0.9.x",
            last_verdict=None,
            worker_response=None,
            rounds_used=0,
            state_reviewed_head=None,
            state_pending_ci=False,
            has_open_findings=False,
            pending_checks=[],
            failing_checks=[],
        )
        self.assertEqual(status, "wait-worker")

    def test_approved_at_current_head(self) -> None:
        status = determine_status(
            mergeable="MERGEABLE",
            head="head1",
            base="dev/0.9.x",
            last_verdict={"head": "head1", "verdict": "approve"},
            worker_response=None,
            rounds_used=1,
            state_reviewed_head="head1",
            state_pending_ci=False,
            has_open_findings=False,
            pending_checks=[],
            failing_checks=[],
            macos_ci_passed=True,
        )
        self.assertEqual(status, "approved")

    def test_changes_requested_without_response_is_wait_worker(self) -> None:
        status = determine_status(
            mergeable="MERGEABLE",
            head="head1",
            base="dev/0.9.x",
            last_verdict={"head": "head1", "verdict": "changes-requested"},
            worker_response=None,
            rounds_used=1,
            state_reviewed_head="head1",
            state_pending_ci=False,
            has_open_findings=True,
            pending_checks=[],
            failing_checks=[],
        )
        self.assertEqual(status, "wait-worker")

    def test_changes_requested_with_response_is_review(self) -> None:
        status = determine_status(
            mergeable="MERGEABLE",
            head="head1",
            base="dev/0.9.x",
            last_verdict={"head": "head1", "verdict": "changes-requested"},
            worker_response={"head": "head1"},
            rounds_used=1,
            state_reviewed_head="head1",
            state_pending_ci=False,
            has_open_findings=True,
            pending_checks=["Test"],
            failing_checks=[],
        )
        self.assertEqual(status, "review")

    def test_new_head_after_verdict_is_review(self) -> None:
        status = determine_status(
            mergeable="MERGEABLE",
            head="head2",
            base="dev/0.9.x",
            last_verdict={"head": "head1", "verdict": "changes-requested"},
            worker_response=None,
            rounds_used=1,
            state_reviewed_head="head1",
            state_pending_ci=False,
            has_open_findings=True,
            pending_checks=["Test"],
            failing_checks=[],
        )
        self.assertEqual(status, "review")

    def test_unreviewed_head_with_failing_ci_is_review(self) -> None:
        # Crucial fix: failing CI on an unreviewed head must be reviewed, NOT skipped to wait-worker.
        status = determine_status(
            mergeable="MERGEABLE",
            head="head1",
            base="dev/0.9.x",
            last_verdict=None,
            worker_response=None,
            rounds_used=0,
            state_reviewed_head=None,
            state_pending_ci=False,
            has_open_findings=False,
            pending_checks=[],
            failing_checks=["Build (ubuntu-latest)"],
        )
        self.assertEqual(status, "review")

    def test_reviewed_head_waiting_ci_is_await_ci(self) -> None:
        # Head was already reviewed with 0 findings; waiting on CI.
        status = determine_status(
            mergeable="MERGEABLE",
            head="head1",
            base="dev/0.9.x",
            last_verdict=None,
            worker_response=None,
            rounds_used=0,
            state_reviewed_head="head1",
            state_pending_ci=True,
            has_open_findings=False,
            pending_checks=["Test (ubuntu-latest)"],
            failing_checks=[],
        )
        self.assertEqual(status, "await-ci")

    def test_await_ci_turns_to_review_when_ci_green(self) -> None:
        # When pending checks clear with 0 failures and macOS passed, enter review to approve.
        status = determine_status(
            mergeable="MERGEABLE",
            head="head1",
            base="dev/0.9.x",
            last_verdict=None,
            worker_response=None,
            rounds_used=0,
            state_reviewed_head="head1",
            state_pending_ci=True,
            has_open_findings=False,
            pending_checks=[],
            failing_checks=[],
            macos_ci_passed=True,
        )
        self.assertEqual(status, "review")

    def test_reviewed_clean_without_macos_stays_await_ci(self) -> None:
        # Ubuntu+Windows green without a passed macOS check is not ci_green (#3070).
        status, reason, _ = classify(
            mergeable="MERGEABLE",
            head="head1",
            base="dev/0.9.x",
            last_verdict=None,
            worker_response=None,
            rounds_used=0,
            state_reviewed_head="head1",
            state_pending_ci=True,
            has_open_findings=False,
            pending_checks=[],
            failing_checks=[],
            macos_ci_passed=False,
        )
        self.assertEqual(status, "await-ci")
        self.assertIn("macOS", reason)

    def test_has_passed_macos_check(self) -> None:
        self.assertTrue(
            review_queue.has_passed_macos_check(
                [
                    {"name": "Test (macos-15)", "conclusion": "SUCCESS"},
                    {"name": "Build (macos-15)", "conclusion": "SUCCESS"},
                ]
            )
        )
        self.assertFalse(
            review_queue.has_passed_macos_check(
                [
                    {"name": "Test (ubuntu-latest)", "conclusion": "SUCCESS"},
                    {"name": "Test (windows-latest)", "conclusion": "SUCCESS"},
                ]
            )
        )
        # Loop skill macOS job alone must not count as app CI (#3070 G1.2).
        self.assertFalse(
            review_queue.has_passed_macos_check(
                [{"name": "test (macos-latest)", "conclusion": "SUCCESS"}]
            )
        )
        # PR CI skips Build, so Test alone is a pass.
        self.assertTrue(
            review_queue.has_passed_macos_check(
                [
                    {"name": "Test (macos-15)", "conclusion": "SUCCESS"},
                    {"name": "Build", "status": "COMPLETED", "conclusion": "SKIPPED"},
                ]
            )
        )
        # Older cancelled/failed macOS run does not hide a newer green run.
        self.assertTrue(
            review_queue.has_passed_macos_check(
                [
                    {
                        "name": "Test (macos-15)",
                        "conclusion": "CANCELLED",
                        "startedAt": "2026-11-27T01:00:00Z",
                        "workflowName": "LibrAgent CI/CD",
                        "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/1/job/1",
                    },
                    {
                        "name": "Build (macos-15)",
                        "conclusion": "FAILURE",
                        "startedAt": "2026-11-27T01:00:00Z",
                        "workflowName": "LibrAgent CI/CD",
                        "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/1/job/2",
                    },
                    {
                        "name": "Test (macos-15)",
                        "conclusion": "SUCCESS",
                        "startedAt": "2026-11-27T01:05:00Z",
                        "workflowName": "LibrAgent CI/CD",
                        "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/2/job/1",
                    },
                    {
                        "name": "Build (macos-15)",
                        "conclusion": "SUCCESS",
                        "startedAt": "2026-11-27T01:06:00Z",
                        "workflowName": "LibrAgent CI/CD",
                        "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/2/job/2",
                    },
                ]
            )
        )
        # A newer in-progress macOS run is not a pass.
        self.assertFalse(
            review_queue.has_passed_macos_check(
                [
                    {
                        "name": "Test (macos-15)",
                        "conclusion": "SUCCESS",
                        "startedAt": "2026-11-27T01:00:00Z",
                        "workflowName": "LibrAgent CI/CD",
                        "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/1/job/1",
                    },
                    {
                        "name": "Build (macos-15)",
                        "conclusion": "SUCCESS",
                        "startedAt": "2026-11-27T01:00:00Z",
                        "workflowName": "LibrAgent CI/CD",
                        "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/1/job/2",
                    },
                    {
                        "name": "Test (macos-15)",
                        "status": "IN_PROGRESS",
                        "startedAt": "2026-11-27T01:05:00Z",
                        "completedAt": "0001-01-01T00:00:00Z",
                        "workflowName": "LibrAgent CI/CD",
                        "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/2/job/1",
                    },
                ]
            )
        )

    def test_await_ci_turns_to_wait_worker_when_ci_fails(self) -> None:
        # #3123: failing CI is the worker's; the gatekeeper does not diagnose it.
        status = determine_status(
            mergeable="MERGEABLE",
            head="head1",
            base="dev/0.9.x",
            last_verdict=None,
            worker_response=None,
            rounds_used=0,
            state_reviewed_head="head1",
            state_pending_ci=True,
            has_open_findings=False,
            pending_checks=[],
            failing_checks=["Test (macos-15)"],
        )
        self.assertEqual(status, "wait-worker")

    def test_new_head_pushed_while_await_ci_is_review(self) -> None:
        # New commit pushed -> immediately review diff, do not stay in await-ci.
        status = determine_status(
            mergeable="MERGEABLE",
            head="head2",
            base="dev/0.9.x",
            last_verdict=None,
            worker_response=None,
            rounds_used=0,
            state_reviewed_head="head1",
            state_pending_ci=True,
            has_open_findings=False,
            pending_checks=["Test"],
            failing_checks=[],
        )
        self.assertEqual(status, "review")

    def test_stacked_pr_reviewed_clean_awaits_ci(self) -> None:
        # Base is a feature branch -> CI never runs, so the PR stays clean until retargeted.
        status = determine_status(
            mergeable="MERGEABLE",
            head="head1",
            base="fix/2242-docker-skill-roots",
            last_verdict=None,
            worker_response=None,
            rounds_used=0,
            state_reviewed_head="head1",
            state_pending_ci=True,
            has_open_findings=False,
            pending_checks=["Any"],
            failing_checks=[],
        )
        self.assertEqual(status, "await-ci")

    def test_stacked_pr_not_reviewed_yet_is_review(self) -> None:
        self.assertEqual(determine_status(**base_args(base="feat/x", ci_ran=False)), "review")

    def test_max_rounds_escalates(self) -> None:
        status = determine_status(
            mergeable="MERGEABLE",
            head="head6",
            base="dev/0.9.x",
            last_verdict={"head": "head5", "verdict": "changes-requested"},
            worker_response=None,
            rounds_used=5,
            state_reviewed_head="head5",
            state_pending_ci=False,
            has_open_findings=False,
            pending_checks=[],
            failing_checks=[],
        )
        self.assertEqual(status, "escalate")

    def test_is_dev_base(self) -> None:
        self.assertTrue(is_dev_base("dev/0.9.x"))
        self.assertTrue(is_dev_base("main"))
        self.assertTrue(is_dev_base("master"))
        self.assertFalse(is_dev_base("fix/2242-docker-skill-roots"))
        self.assertFalse(is_dev_base("feat/something"))


class GapTests(unittest.TestCase):
    approve = {"head": "head1", "verdict": "approve", "base": "dev/0.9.x"}

    def test_approved_with_ci_failure_is_wait_worker(self) -> None:
        status, reason, _ = classify(**base_args(
            last_verdict=self.approve, rounds_used=1, failing_checks=["Test"]))
        self.assertEqual(status, "wait-worker")
        self.assertIn("CI failing", reason)

    def test_approved_stacked_without_ci_is_review(self) -> None:
        verdict = {**self.approve, "base": "feat/x"}
        status, reason, _ = classify(**base_args(
            base="feat/x", last_verdict=verdict, rounds_used=1, ci_ran=False))
        self.assertEqual(status, "review")
        self.assertIn("without green CI", reason)

    def test_approve_with_no_ci_run_is_review(self) -> None:
        status = determine_status(**base_args(last_verdict=self.approve, rounds_used=1, ci_ran=False))
        self.assertEqual(status, "review")

    def test_approve_with_pending_ci_is_review(self) -> None:
        status = determine_status(**base_args(
            last_verdict=self.approve, rounds_used=1, pending_checks=["Test"]))
        self.assertEqual(status, "review")

    def test_clean_with_no_ci_run_awaits_ci(self) -> None:
        status, reason, _ = classify(**base_args(clean_head="head1", ci_ran=False))
        self.assertEqual(status, "await-ci")
        self.assertIn("no CI run", reason)

    def test_clean_on_stacked_pr_awaits_ci(self) -> None:
        status, reason, _ = classify(**base_args(base="feat/x", clean_head="head1", ci_ran=False))
        self.assertEqual(status, "await-ci")
        self.assertIn("retargeted", reason)

    def test_clean_with_green_ci_is_review_for_verdict(self) -> None:
        status, reason, _ = classify(**base_args(clean_head="head1"))
        self.assertEqual(status, "review")
        self.assertIn("CI green", reason)

    def test_base_change_after_approve_is_review(self) -> None:
        verdict = {**self.approve, "base": "feat/x"}
        status, reason, _ = classify(**base_args(
            base="dev/0.9.x", last_verdict=verdict, rounds_used=1, reviewed_base="feat/x"))
        self.assertEqual(status, "review")
        self.assertIn("base changed", reason)

    def test_missing_state_with_clean_marker_is_await_ci(self) -> None:
        status = determine_status(**base_args(
            clean_head="head1", state_reviewed_head=None, pending_checks=["Test"]))
        self.assertEqual(status, "await-ci")

    def test_clean_marker_for_old_head_is_review(self) -> None:
        status = determine_status(**base_args(clean_head="head0", pending_checks=["Test"]))
        self.assertEqual(status, "review")

    def test_clean_marker_with_green_ci_is_review(self) -> None:
        status = determine_status(**base_args(clean_head="head1"))
        self.assertEqual(status, "review")

    # A PR that had changes requested at older heads and is now clean at this one.
    earlier = {"head": "head0", "verdict": "changes-requested", "base": "dev/0.9.x"}

    def test_clean_after_earlier_verdicts_awaits_pending_ci(self) -> None:
        status, reason, _ = classify(**base_args(
            last_verdict=self.earlier, rounds_used=4, clean_head="head1",
            pending_checks=["Test"]))
        self.assertEqual(status, "await-ci")
        self.assertIn("waiting for pending CI", reason)

    def test_clean_after_earlier_verdicts_with_green_ci_asks_for_the_verdict(self) -> None:
        status, reason, priority = classify(**base_args(
            last_verdict=self.earlier, rounds_used=4, clean_head="head1"))
        self.assertEqual(status, "review")
        self.assertIn("issue the verdict", reason)
        self.assertEqual(priority, 1)

    def test_clean_after_earlier_verdicts_with_failing_ci_is_wait_worker(self) -> None:
        status, reason, _ = classify(**base_args(
            last_verdict=self.earlier, rounds_used=4, clean_head="head1",
            failing_checks=["Test"]))
        self.assertEqual(status, "wait-worker")
        self.assertIn("worker fixes it", reason)

    def test_clean_for_an_older_head_after_verdicts_is_a_new_head(self) -> None:
        status, reason, _ = classify(**base_args(
            head="head2", last_verdict=self.earlier, rounds_used=4, clean_head="head1",
            pending_checks=["Test"]))
        self.assertEqual(status, "review")
        self.assertIn("new head", reason)

    def test_clean_after_earlier_verdicts_still_hits_the_round_limit(self) -> None:
        status, _, _ = classify(**base_args(
            last_verdict=self.earlier, rounds_used=5, clean_head="head1",
            pending_checks=["Test"]))
        self.assertEqual(status, "escalate")

    def test_approve_in_the_last_round_is_approved_not_escalated(self) -> None:
        status, _, _ = classify(**base_args(
            last_verdict=self.approve, rounds_used=5))
        self.assertEqual(status, "approved")

    def test_approve_in_the_last_round_still_escalates_after_a_push(self) -> None:
        status, _, _ = classify(**base_args(
            head="head2", last_verdict=self.approve, rounds_used=5))
        self.assertEqual(status, "escalate")

    # Changes requested at the current head, then a clean marker at the same head
    # (the worker fixed the PR body, so no new commit).
    requested_here = {"head": "head1", "verdict": "changes-requested", "base": "dev/0.9.x"}
    answered = {"round": "3", "createdAt": "2026-01-01T00:00:00Z"}

    def test_clean_after_changes_requested_at_the_same_head_awaits_pending_ci(self) -> None:
        status, reason, _ = classify(**base_args(
            last_verdict=self.requested_here, rounds_used=3, worker_response=self.answered,
            clean_head="head1", pending_checks=["Test"]))
        self.assertEqual(status, "await-ci")
        self.assertIn("waiting for pending CI", reason)

    def test_clean_after_changes_requested_at_the_same_head_with_green_ci_asks_for_the_verdict(self) -> None:
        status, reason, _ = classify(**base_args(
            last_verdict=self.requested_here, rounds_used=3, worker_response=self.answered,
            clean_head="head1"))
        self.assertEqual(status, "review")
        self.assertIn("issue the verdict", reason)

    def test_clean_at_the_same_head_without_a_response_awaits_ci(self) -> None:
        status, _, _ = classify(**base_args(
            last_verdict=self.requested_here, rounds_used=3, clean_head="head1",
            pending_checks=["Test"]))
        self.assertEqual(status, "await-ci")

    def test_worker_response_without_a_clean_marker_is_still_review(self) -> None:
        status, reason, _ = classify(**base_args(
            last_verdict=self.requested_here, rounds_used=3, worker_response=self.answered))
        self.assertEqual(status, "review")
        self.assertIn("worker responded", reason)

    def test_state_alone_does_not_override_changes_requested_at_the_head(self) -> None:
        # Only a clean marker on GitHub counts here; state.json can be stale.
        status, _, _ = classify(**base_args(
            last_verdict=self.requested_here, rounds_used=3,
            state_reviewed_head="head1", state_pending_ci=True, pending_checks=["Test"]))
        self.assertEqual(status, "wait-worker")

    def test_rebased_head_is_review(self) -> None:
        last = {"head": "old", "verdict": "changes-requested"}
        status, reason, _ = classify(**base_args(
            last_verdict=last, rounds_used=1, worker_response={"head": "head1"}, rebased=True))
        self.assertEqual(status, "review")
        self.assertIn("rebased", reason)

    def test_is_rebased(self) -> None:
        self.assertFalse(is_rebased(None, "h", lambda a, b: True))
        self.assertFalse(is_rebased("h", "h", lambda a, b: False))
        self.assertFalse(is_rebased("old", "new", lambda a, b: True))
        self.assertTrue(is_rebased("old", "new", lambda a, b: False))

    def test_owner_comment_after_verdict_is_review(self) -> None:
        last = {"head": "head1", "verdict": "changes-requested"}
        status, _, priority = classify(**base_args(
            last_verdict=last, rounds_used=1, owner_comment=True))
        self.assertEqual(status, "review")
        self.assertEqual(priority, 0)

    def test_owner_comment_beats_approved(self) -> None:
        status = determine_status(**base_args(
            last_verdict=self.approve, rounds_used=1, owner_comment=True))
        self.assertEqual(status, "review")

    def test_owner_comments_after_filters(self) -> None:
        comments = [
            {"author": {"login": "me"}, "body": "<!-- gatekeeper-loop: round=1 verdict=clean head=a -->",
             "createdAt": "2026-01-01T00:00:00Z"},
            {"author": {"login": "me"}, "body": "README에 secret 언급 추가", "createdAt": "2026-01-02T00:00:00Z"},
            {"author": {"login": "bot[bot]"}, "body": "ci", "createdAt": "2026-01-02T00:00:00Z"},
            {"author": {"login": "rando"}, "body": "hi", "createdAt": "2026-01-02T00:00:00Z",
             "authorAssociation": "NONE"},
            {"author": {"login": "me"}, "body": "old note", "createdAt": "2025-12-31T00:00:00Z"},
        ]
        found = owner_comments_after(comments, "me", "2026-01-01T00:00:00Z")
        self.assertEqual([c["body"] for c in found], ["README에 secret 언급 추가"])

    def test_clean_marker_parsed(self) -> None:
        comments = [{"author": {"login": "me"}, "createdAt": "t",
                     "body": "<!-- gatekeeper-loop: verdict=clean head=abc -->"}]
        verdicts, _ = parse_markers(comments, "me")
        self.assertEqual(verdicts[0]["verdict"], "clean")
        self.assertEqual(verdicts[0]["head"], "abc")

    def test_verdict_with_code_quality_section_parsed(self) -> None:
        body = """<!-- gatekeeper-loop: round=1 verdict=changes-requested head=deadbeef base=dev/0.9.x -->

## Gatekeeper · round 1 · Changes requested

### Required

- **G1.1** `src/lib.rs:10` — missing edge case.

### Code quality score (informational)

Total **58/100**. Does not affect the verdict above.

- **Correctness incl. boundary conditions (18/30)** — `src/lib.rs:10` — empty input not handled.
"""
        comments = [{"author": {"login": "me"}, "createdAt": "t", "body": body}]
        verdicts, _ = parse_markers(comments, "me")
        self.assertEqual(len(verdicts), 1)
        self.assertEqual(verdicts[0]["verdict"], "changes-requested")
        self.assertEqual(verdicts[0]["round"], "1")
        self.assertEqual(verdicts[0]["head"], "deadbeef")

    def test_protected_skill_prefixes(self) -> None:
        self.assertIn(".agents/skills/gatekeeper-loop/", PROTECTED_SKILL_PREFIXES)
        self.assertIn(".agents/skills/worker-loop/", PROTECTED_SKILL_PREFIXES)

    def test_touches_human_only_paths(self) -> None:
        self.assertTrue(
            touches_human_only_paths([".agents/skills/worker-loop/docs/foo.md"])
        )
        self.assertTrue(
            touches_human_only_paths([".agents/skills/gatekeeper-loop/scripts/review_queue.py"])
        )
        self.assertFalse(touches_human_only_paths(["src/lib.rs", "README.md"]))

    def test_human_only_paths_use_normal_review_status(self) -> None:
        """Loop-skill PRs stay in review like any other unreviewed PR."""
        status, reason, priority = classify(**base_args())
        self.assertEqual(status, "review")
        self.assertIn("not reviewed", reason)
        self.assertEqual(priority, 1)

    def test_quoted_markers_ignored(self) -> None:
        comments = [
            {"author": {"login": "me"}, "createdAt": "t",
             "body": "> <!-- gatekeeper-loop: verdict=approve head=abc -->\nQuoting older verdict"}
        ]
        verdicts, responses = parse_markers(comments, "me")
        self.assertEqual(len(verdicts), 0)
        self.assertEqual(len(responses), 0)

    def test_bom_marker_parsed(self) -> None:
        self.assertTrue(START_MARKER.match("\ufeff<!-- gatekeeper-loop: verdict=approve -->"))
        comments = [
            {"author": {"login": "me"}, "createdAt": "t",
             "body": "\ufeff<!-- gatekeeper-loop: verdict=clean head=abc -->"}
        ]
        verdicts, _ = parse_markers(comments, "me")
        self.assertEqual(len(verdicts), 1)
        self.assertEqual(verdicts[0]["verdict"], "clean")

    def test_owner_comment_quoting_marker_is_surfaced(self) -> None:
        comments = [
            {"author": {"login": "me"},
             "body": "> <!-- gatekeeper-loop: verdict=changes-requested -->\nOwner comment quoting feedback",
             "createdAt": "2026-01-02T00:00:00Z"}
        ]
        found = owner_comments_after(comments, "me", "2026-01-01T00:00:00Z")
        self.assertEqual(len(found), 1)

    def test_every_status_has_reason(self) -> None:
        for kwargs in (
            base_args(mergeable="CONFLICTING"),
            base_args(),
            base_args(rounds_used=5, last_verdict={"head": "x", "verdict": "changes-requested"}),
        ):
            self.assertTrue(classify(**kwargs)[1])


class SecuritySensitiveTests(unittest.TestCase):
    def test_policy_paths_only(self) -> None:
        paths = ["src-tauri/src/secret_fallback.rs", "src/foo.rs"]
        info = classify_sensitive_paths(paths)
        self.assertEqual(info["securitySensitivePolicyPaths"], ["src-tauri/src/secret_fallback.rs"])
        self.assertEqual(info["securitySensitiveBehaviorHints"], [])
        self.assertEqual(info["securitySensitive"], ["src-tauri/src/secret_fallback.rs"])

    def test_behavior_hint_without_policy_match(self) -> None:
        paths = ["src-tauri/src/rust_executor/client.rs", "docs/readme.md"]
        info = classify_sensitive_paths(paths)
        self.assertEqual(info["securitySensitivePolicyPaths"], [])
        self.assertIn("src-tauri/src/rust_executor/client.rs", info["securitySensitiveBehaviorHints"])
        self.assertIn("src-tauri/src/rust_executor/client.rs", info["securitySensitive"])

    def test_combined_dedupes(self) -> None:
        paths = ["src/secret_store.rs", "src/session_api/routes.rs"]
        info = classify_sensitive_paths(paths)
        self.assertEqual(len(info["securitySensitive"]), 2)
        self.assertIn("src/secret_store.rs", info["securitySensitivePolicyPaths"])
        self.assertIn("src/session_api/routes.rs", info["securitySensitiveBehaviorHints"])


class PostingChecksTests(unittest.TestCase):
    def test_markers_at_head_filters(self) -> None:
        markers = [
            {"verdict": "clean", "head": "aaa", "round": None},
            {"verdict": "changes-requested", "head": "bbb", "round": "1"},
            {"verdict": "clean", "head": "bbb", "round": None},
        ]
        at_b = markers_at_head(markers, "bbb")
        self.assertEqual(len(at_b), 2)
        self.assertEqual({m["verdict"] for m in at_b}, {"changes-requested", "clean"})

    def test_posting_checks_exposes_head_markers(self) -> None:
        head = "deadbeef"
        markers = [
            {"verdict": "clean", "head": head, "round": None, "createdAt": "t1"},
            {"verdict": "changes-requested", "head": "other", "round": "1", "createdAt": "t0"},
        ]
        last = {"verdict": "changes-requested", "head": "other", "round": "1"}
        checks = posting_checks(head=head, markers=markers, last_verdict=last)
        self.assertEqual(checks["headSha"], head)
        self.assertEqual(len(checks["markersAtHead"]), 1)
        self.assertIsNone(checks["lastVerdictAtHead"])


class LatestCleanMarkerTests(unittest.TestCase):
    verdict = {"createdAt": "2026-01-01T10:00:00Z"}
    response = {"createdAt": "2026-01-01T11:00:00Z"}

    def test_clean_after_the_response_counts(self) -> None:
        clean = {"createdAt": "2026-01-01T12:00:00Z", "head": "h"}
        self.assertEqual(latest_clean_marker([clean], self.verdict, self.response), clean)

    def test_clean_before_a_later_response_does_not_count(self) -> None:
        clean = {"createdAt": "2026-01-01T10:30:00Z", "head": "h"}
        self.assertIsNone(latest_clean_marker([clean], self.verdict, self.response))

    def test_clean_before_the_last_verdict_does_not_count(self) -> None:
        clean = {"createdAt": "2026-01-01T09:00:00Z", "head": "h"}
        self.assertIsNone(latest_clean_marker([clean], self.verdict, None))

    def test_without_verdicts_the_newest_clean_counts(self) -> None:
        older = {"createdAt": "2026-01-01T09:00:00Z", "head": "a"}
        newer = {"createdAt": "2026-01-01T12:00:00Z", "head": "b"}
        self.assertEqual(latest_clean_marker([older, newer], None, None), newer)


class EscalationAndOwnerVisibilityTests(unittest.TestCase):
    def _round5_verdicts(self) -> list[dict]:
        return [
            {"round": "1", "verdict": "changes-requested", "head": "h1", "createdAt": "2026-11-19T01:00:00Z"},
            {"round": "2", "verdict": "changes-requested", "head": "h2", "createdAt": "2026-11-19T02:00:00Z"},
            {"round": "3", "verdict": "changes-requested", "head": "h3", "createdAt": "2026-11-19T03:00:00Z"},
            {"round": "4", "verdict": "changes-requested", "head": "h4", "createdAt": "2026-11-19T04:00:00Z"},
            {"round": "5", "verdict": "escalate", "head": "h5", "createdAt": "2026-11-19T05:00:00Z"},
        ]

    def test_rounds_are_counted_from_the_last_escalate_marker(self) -> None:
        verdicts = self._round5_verdicts()
        self.assertEqual(rounds_since_restart([]), 0)
        self.assertEqual(rounds_since_restart(verdicts[:4]), 4)
        self.assertEqual(rounds_since_restart(verdicts), 0)

    def test_escalate_verdict_with_the_label_waits_for_the_owner(self) -> None:
        verdicts = self._round5_verdicts()
        status, reason, _ = classify(**base_args(
            head="h5", last_verdict=verdicts[-1], rounds_used=0))
        self.assertEqual(status, "escalate")
        self.assertIn("waiting for owner to remove", reason)

    def test_an_owner_comment_does_not_reopen_an_escalated_pr(self) -> None:
        """The label still waits on the owner, so a comment cannot restart it."""
        verdicts = self._round5_verdicts()
        status, reason, _ = classify(**base_args(
            head="h5", last_verdict=verdicts[-1], rounds_used=0, owner_comment=True))
        self.assertEqual(status, "escalate")
        self.assertIn("waiting for owner to remove", reason)

    def test_owner_removal_restarts_the_round_count(self) -> None:
        """The first verdict after an `escalate` marker is round 1, not round 6."""
        verdicts = self._round5_verdicts()
        status, reason, priority = classify(**base_args(
            head="h5", last_verdict=verdicts[-1], rounds_used=0,
            escalate_label_present=False))
        self.assertEqual(status, "review")
        self.assertEqual(priority, 0)
        self.assertIn("round count restarted at 0", reason)

    def test_a_resumed_run_gets_the_round_limit_again_not_two_extra_rounds(self) -> None:
        resumed = self._round5_verdicts() + [
            {"round": str(n), "verdict": "changes-requested", "head": f"h{n}",
             "createdAt": f"2026-11-19T{n:02d}:00:00Z"}
            for n in range(6, 10)
        ]
        self.assertEqual(rounds_since_restart(resumed), 4)
        status, _, _ = classify(**base_args(
            head="h9", last_verdict=resumed[-1], rounds_used=rounds_since_restart(resumed)))
        self.assertNotEqual(status, "escalate")

        one_more = resumed + [
            {"round": "10", "verdict": "changes-requested", "head": "h10",
             "createdAt": "2026-11-19T10:00:00Z"}
        ]
        self.assertEqual(rounds_since_restart(one_more), 5)
        status_limited, reason_limited, _ = classify(**base_args(
            head="h11", last_verdict=one_more[-1],
            rounds_used=rounds_since_restart(one_more)))
        self.assertEqual(status_limited, "escalate")
        self.assertIn("round limit (5) reached", reason_limited)

    def test_only_the_round_limit_and_the_label_wait_escalate(self) -> None:
        """A dispute is decided by the gatekeeper, so nothing else may escalate a PR."""
        changes = {"head": "head1", "verdict": "changes-requested", "base": "dev/0.9.x"}
        response = {"round": "2", "createdAt": "2026-02-01T00:00:00Z"}
        cases = [
            base_args(head="head1", last_verdict=changes, rounds_used=2,
                      worker_response=response),
            base_args(head="head1", last_verdict=changes, rounds_used=4,
                      worker_response=response),
            base_args(head="head1", last_verdict=changes, rounds_used=2, owner_comment=True),
            base_args(head="head1", last_verdict=changes, rounds_used=4, clean_head="head1"),
        ]
        for kwargs in cases:
            self.assertNotEqual(classify(**kwargs)[0], "escalate")

    def test_owner_comment_followed_by_worker_response_is_still_reported(self) -> None:
        comments = [
            {
                "author": {"login": "fritzprix"},
                "authorAssociation": "OWNER",
                "createdAt": "2026-11-19T05:00:00Z",
                "body": "<!-- gatekeeper-loop: round=5 verdict=escalate head=h5 -->\nEscalated.",
            },
            {
                "author": {"login": "fritzprix"},
                "authorAssociation": "OWNER",
                "createdAt": "2026-11-19T05:30:00Z",
                "body": "Remove the label and keep the narrow scope; I want one more round.",
                "url": "https://github.com/fritzprix/libr-agent/pull/2906#issuecomment-1",
            },
            {
                "author": {"login": "fritzprix"},
                "authorAssociation": "OWNER",
                "createdAt": "2026-11-19T06:00:00Z",
                "body": "<!-- worker-loop: response round=5 head=h6 -->\nFixed per owner note.",
            },
        ]
        markers, responses = parse_markers(comments, "fritzprix")
        self.assertEqual(len(markers), 1)
        self.assertEqual(len(responses), 1)

        since = last_gatekeeper_marker_at(markers)
        owner = owner_comments_after(comments, "fritzprix", since)
        self.assertEqual(len(owner), 1)
        self.assertIn("Remove the label", owner[0]["body"])

    def test_resumed_with_clean_marker_at_head_awaits_ci_then_approves(self) -> None:
        """G1.1: clean marker at current head must not re-trigger full review after resume."""
        verdicts = self._round5_verdicts()
        status_pending, reason_pending, _ = classify(
            **base_args(
                head="h5",
                last_verdict=verdicts[-1],
                rounds_used=0,
                escalate_label_present=False,
                clean_head="h5",
                pending_checks=["Test (ubuntu-latest)"],
            )
        )
        self.assertEqual(status_pending, "await-ci")
        self.assertIn("waiting for pending CI", reason_pending)

        status_green, reason_green, priority_green = classify(
            **base_args(
                head="h5",
                last_verdict=verdicts[-1],
                rounds_used=0,
                escalate_label_present=False,
                clean_head="h5",
                pending_checks=[],
                failing_checks=[],
            )
        )
        self.assertEqual(status_green, "review")
        self.assertEqual(priority_green, 1)
        self.assertIn("CI green at this head", reason_green)

    def test_summarize_counts_rounds_from_markers_without_a_timeline_call(self) -> None:
        """Verdict markers decide the round number; no timeline fetch is made."""
        def fake_gh(*args):
            if args[0] != "pr":
                raise AssertionError(f"unexpected gh call: {args}")
            comments = [
                {
                    "author": {"login": "fritzprix"},
                    "authorAssociation": "OWNER",
                    "createdAt": f"2026-11-19T0{i}:00:00Z",
                    "body": f"<!-- gatekeeper-loop: round={i} verdict={'escalate' if i == 5 else 'changes-requested'} head=h{i} base=dev/0.9.x -->",
                }
                for i in range(1, 6)
            ]
            return json.dumps({
                "number": 2906,
                "title": "Test PR",
                "url": "https://github.com/fritzprix/libr-agent/pull/2906",
                "headRefName": "feat/test",
                "headRefOid": "h5",
                "baseRefName": "dev/0.9.x",
                "isDraft": False,
                "mergeable": "MERGEABLE",
                "createdAt": "2026-11-19T00:00:00Z",
                "statusCheckRollup": [{"name": "Test", "conclusion": "SUCCESS"}],
                "comments": comments,
                "labels": [],
                "files": [{"path": "src/app.ts"}],
            })

        with patch.object(review_queue, "gh", fake_gh):
            entry = summarize(2906, "fritzprix")

        # The label is gone, so the owner removed it: the next round is 1, not 6.
        self.assertEqual(entry["status"], "review")
        self.assertEqual(entry["round"], 1)
        self.assertEqual(entry["whoseTurn"], "gatekeeper")
        self.assertEqual(entry["labelMismatch"], [], "the resume must not re-add the label")


class BlockedStatusTests(unittest.TestCase):
    """Issue #2995: a PR with an open blocker is parked, not reviewed."""

    def test_open_blocker_is_blocked_at_priority_9(self):
        status, reason, priority = classify(**base_args(open_blockers=[9]))
        self.assertEqual(status, "blocked")
        self.assertEqual(priority, 9)
        self.assertIn("#9", reason)

    def test_multiple_open_blockers_are_listed(self):
        status, reason, _ = classify(**base_args(open_blockers=[3, 7]))
        self.assertEqual(status, "blocked")
        self.assertIn("#3", reason)
        self.assertIn("#7", reason)

    def test_only_closed_blockers_are_not_blocked(self):
        status, _, priority = classify(**base_args(open_blockers=[]))
        self.assertNotEqual(status, "blocked")

    def test_escalated_outranks_blocked_outranks_conflict(self):
        # Shared overlap order: escalated > open blocker > merge conflict.
        escalated, _, _ = classify(**base_args(
            open_blockers=[9],
            last_verdict={"verdict": "escalate", "head": "head1", "createdAt": "2026-11-01T00:00:00Z"},
            rounds_used=99,
        ))
        self.assertEqual(escalated, "escalate")
        conflict, _, _ = classify(**base_args(open_blockers=[9], mergeable="CONFLICTING"))
        self.assertEqual(conflict, "blocked")

    def test_determine_status_accepts_open_blockers(self):
        self.assertEqual(determine_status(**base_args(open_blockers=[9])), "blocked")

    def test_rebase_ready_is_wait_worker_even_with_old_failing_ci(self):
        status, reason, priority = classify(**base_args(
            clean_head="head1",
            failing_checks=["Test (ubuntu-latest)"],
            rebase_ready=True,
        ))
        self.assertEqual(status, "wait-worker")
        self.assertEqual(priority, 9)
        self.assertIn("rebase", reason)

    def test_summarize_reads_blockers_from_closing_issue_using_stubbed_gh(self):
        seen_api = []

        def fake_gh(*args):
            if args[:2] == ("pr", "view"):
                return json.dumps({
                    "number": 3026,
                    "title": "Test PR",
                    "body": "Fixes #2995",
                    "url": "https://github.com/fritzprix/libr-agent/pull/3026",
                    "headRefName": "skills/test-2995",
                    "headRefOid": "h1",
                    "baseRefName": "dev/0.9.x",
                    "isDraft": False,
                    "mergeable": "MERGEABLE",
                    "createdAt": "2026-11-19T00:00:00Z",
                    "statusCheckRollup": [{"name": "Test", "conclusion": "FAILURE"}],
                    "comments": [{
                        "author": {"login": "fritzprix"},
                        "createdAt": "2026-11-19T01:00:00Z",
                        "body": "<!-- gatekeeper-loop: round=1 verdict=clean head=h1 base=dev/0.9.x -->",
                    }],
                    "labels": [],
                    "files": [{"path": "src/app.ts"}],
                })
            seen_api.append(args)
            return json.dumps([{"number": 99, "state": "open"}])

        with patch.object(review_queue, "gh", fake_gh):
            entry = summarize(3026, "fritzprix")

        self.assertEqual(entry["status"], "blocked")
        self.assertEqual(entry["whoseTurn"], "none")
        self.assertEqual(seen_api, [("api", "repos/{owner}/{repo}/issues/2995/dependencies/blocked_by")])

    def test_old_closed_dependency_does_not_trigger_rebase_on_green_or_failing_ci(self):
        for conclusion in ("SUCCESS", "FAILURE"):
            def fake_gh(*args, conclusion=conclusion):
                if args[:2] == ("pr", "view"):
                    return json.dumps({
                        "number": 3026,
                        "title": "Test PR",
                        "body": "Fixes #2995",
                        "url": "https://github.com/fritzprix/libr-agent/pull/3026",
                        "headRefName": "skills/test-2995",
                        "headRefOid": "h1",
                        "baseRefName": "dev/0.9.x",
                        "isDraft": False,
                        "mergeable": "MERGEABLE",
                        "createdAt": "2026-11-19T00:00:00Z",
                        "statusCheckRollup": [
                            {"name": "Test (ubuntu-latest)", "conclusion": conclusion},
                            {"name": "Build (ubuntu-latest)", "conclusion": conclusion},
                            {"name": "Test (macos-15)", "conclusion": conclusion},
                            {"name": "Build (macos-15)", "conclusion": conclusion},
                        ],
                        "comments": [{
                            "author": {"login": "fritzprix"},
                            "createdAt": "2026-11-19T12:00:00Z",
                            "body": "<!-- gatekeeper-loop: round=1 verdict=clean head=h1 base=dev/0.9.x -->",
                        }],
                        "labels": [],
                        "files": [{"path": "src/app.ts"}],
                    })
                return json.dumps([{"number": 2994, "state": "closed", "closed_at": "2026-11-19T08:00:00Z"}])

            with patch.object(review_queue, "gh", fake_gh):
                entry = summarize(3026, "fritzprix")
            # An old closed blocker never triggers a rebase; failing CI is the worker's (#3123).
            self.assertEqual(entry["status"], "review" if conclusion == "SUCCESS" else "wait-worker")

    def test_blocker_lookup_error_is_blocked_unknown(self):
        """#2995 G3.1: fail closed — an unread blocker list is never "not blocked"."""
        status, reason, priority = classify(**base_args(blocker_lookup_error="gh api -> HTTP 403"))
        self.assertEqual(status, "blocked-unknown")
        self.assertEqual(priority, 9)
        self.assertIn("HTTP 403", reason)

    def test_escalate_still_outranks_a_lookup_error(self):
        status, _, _ = classify(**base_args(
            blocker_lookup_error="gh api -> HTTP 403",
            last_verdict={"verdict": "escalate", "head": "head1"},
        ))
        self.assertEqual(status, "escalate")

    def test_blocker_lookup_error_parks_that_pr_and_keeps_the_queue_running(self):
        """#2995 G3.1: a failed lookup is reported per PR and does not abort the tick."""
        def fake_gh(*args):
            if args[:2] == ("pr", "view"):
                number = int(args[2])
                return json.dumps({
                    "number": number,
                    "title": f"Test PR {number}",
                    "body": f"Fixes #{number}",
                    "url": f"https://github.com/fritzprix/libr-agent/pull/{number}",
                    "headRefName": f"skills/test-{number}",
                    "headRefOid": "h1",
                    "baseRefName": "dev/0.9.x",
                    "isDraft": False,
                    "mergeable": "MERGEABLE",
                    "createdAt": "2026-11-19T00:00:00Z",
                    "statusCheckRollup": [{"name": "Test", "conclusion": "SUCCESS"}],
                    "comments": [],
                    "labels": [],
                    "files": [{"path": "src/app.ts"}],
                })
            if "/issues/3026/" in args[1]:
                raise RuntimeError("gh: HTTP 403 (Forbidden)")
            return json.dumps([])

        with patch.object(review_queue, "gh", fake_gh):
            broken = summarize(3026, "fritzprix")
            healthy = summarize(3027, "fritzprix")

        self.assertIn("403", broken["blockerLookupError"])
        self.assertEqual(broken["status"], "blocked-unknown")
        self.assertEqual(broken["whoseTurn"], "error")
        self.assertIsNone(healthy["blockerLookupError"])
        self.assertEqual(healthy["status"], "review")

    def test_subprocess_http_403_through_real_gh_sets_blocked_unknown_and_continues(self):
        import subprocess

        def fake_run(cmd, **_kwargs):
            if cmd[:3] == ["gh", "pr", "view"]:
                number = int(cmd[3])
                payload = {
                    "number": number,
                    "title": f"Test PR {number}",
                    "body": f"Fixes #{number}",
                    "url": f"https://github.com/fritzprix/libr-agent/pull/{number}",
                    "headRefName": f"skills/test-{number}",
                    "headRefOid": "h1",
                    "baseRefName": "dev/0.9.x",
                    "isDraft": False,
                    "mergeable": "MERGEABLE",
                    "createdAt": "2026-11-19T00:00:00Z",
                    "statusCheckRollup": [{"name": "Test", "conclusion": "SUCCESS"}],
                    "comments": [],
                    "labels": [{"name": "gatekeeper:approved"}] if number == 3026 else [],
                    "files": [{"path": "src/app.ts"}],
                }
                return subprocess.CompletedProcess(cmd, 0, stdout=json.dumps(payload), stderr="")
            if cmd[:2] == ["gh", "api"] and "/issues/3026/dependencies/blocked_by" in cmd[2]:
                return subprocess.CompletedProcess(cmd, 1, stdout="", stderr="gh: HTTP 403 (Forbidden)")
            if cmd[:2] == ["gh", "api"] and "/dependencies/blocked_by" in cmd[2]:
                return subprocess.CompletedProcess(cmd, 0, stdout="[]", stderr="")
            return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

        with patch.object(review_queue.subprocess, "run", fake_run):
            broken = summarize(3026, "fritzprix")
            healthy = summarize(3027, "fritzprix")

        self.assertIn("403", broken["blockerLookupError"])
        self.assertEqual(broken["status"], "blocked-unknown")
        self.assertFalse(broken["staleApprovedLabel"])
        self.assertFalse(broken["reviewCleanLabelRemoved"])
        self.assertIsNone(healthy["blockerLookupError"])
        self.assertEqual(healthy["status"], "review")

    def test_stale_review_clean_label_when_head_moved(self) -> None:
        calls = []

        def fake_gh(*args):
            calls.append(args)
            if args[:2] == ("pr", "view"):
                return json.dumps({
                    "number": 3070,
                    "title": "CI PR",
                    "body": "Fixes #3070",
                    "url": "https://github.com/fritzprix/libr-agent/pull/3070",
                    "headRefName": "feat/ci",
                    "headRefOid": "head-new",
                    "baseRefName": "dev/0.9.x",
                    "isDraft": False,
                    "mergeable": "MERGEABLE",
                    "createdAt": "2026-11-27T00:00:00Z",
                    "statusCheckRollup": [
                        {"name": "Test (ubuntu-latest)", "conclusion": "SUCCESS"},
                        {"name": "Test (windows-latest)", "conclusion": "SUCCESS"},
                    ],
                    "comments": [{
                        "author": {"login": "fritzprix"},
                        "createdAt": "2026-11-27T01:00:00Z",
                        "body": "<!-- gatekeeper-loop: verdict=clean head=head-old base=dev/0.9.x -->",
                    }],
                    "labels": [{"name": "gatekeeper:review-clean"}],
                    "files": [{"path": ".github/workflows/ci.yml"}],
                })
            return json.dumps([])

        with patch.object(review_queue, "gh", fake_gh):
            entry = summarize(3070, "fritzprix")
        self.assertTrue(entry["reviewCleanLabelRemoved"])
        self.assertIsNone(entry["reviewCleanLabelError"])
        self.assertNotIn("gatekeeper:review-clean", entry["labels"])
        self.assertIn(("pr", "edit", "3070", "--remove-label", "gatekeeper:review-clean"), calls)

    def test_review_clean_label_removal_error_is_reported(self) -> None:
        def fake_gh(*args):
            if args[:2] == ("pr", "edit"):
                sys.exit("gh pr edit failed: HTTP 502")
            if args[:2] == ("pr", "view"):
                return json.dumps({
                    "number": 3070,
                    "title": "CI PR",
                    "body": "Fixes #3070",
                    "url": "https://github.com/fritzprix/libr-agent/pull/3070",
                    "headRefName": "feat/ci",
                    "headRefOid": "head-new",
                    "baseRefName": "dev/0.9.x",
                    "isDraft": False,
                    "mergeable": "MERGEABLE",
                    "createdAt": "2026-11-27T00:00:00Z",
                    "statusCheckRollup": [],
                    "comments": [{
                        "author": {"login": "fritzprix"},
                        "createdAt": "2026-11-27T01:00:00Z",
                        "body": "<!-- gatekeeper-loop: verdict=clean head=head-old base=dev/0.9.x -->",
                    }],
                    "labels": [{"name": "gatekeeper:review-clean"}],
                    "files": [{"path": ".github/workflows/ci.yml"}],
                })
            return json.dumps([])

        with patch.object(review_queue, "gh", fake_gh):
            entry = summarize(3070, "fritzprix")
        self.assertFalse(entry["reviewCleanLabelRemoved"])
        self.assertIn("502", entry["reviewCleanLabelError"])
        self.assertIn("gatekeeper:review-clean", entry["labels"])

    def _approve_at_head_payload(self, checks: list[dict]) -> str:
        return json.dumps({
            "number": 3070,
            "title": "CI PR",
            "body": "Fixes #3070",
            "url": "https://github.com/fritzprix/libr-agent/pull/3070",
            "headRefName": "feat/ci",
            "headRefOid": "head-same",
            "baseRefName": "dev/0.9.x",
            "isDraft": False,
            "mergeable": "MERGEABLE",
            "createdAt": "2026-11-27T00:00:00Z",
            "statusCheckRollup": checks,
            "comments": [
                {
                    "author": {"login": "fritzprix"},
                    "createdAt": "2026-11-27T01:00:00Z",
                    "body": "<!-- gatekeeper-loop: verdict=clean head=head-same base=dev/0.9.x -->",
                },
                {
                    "author": {"login": "fritzprix"},
                    "createdAt": "2026-11-27T01:30:00Z",
                    "body": "<!-- gatekeeper-loop: round=1 verdict=approve head=head-same base=dev/0.9.x -->",
                },
            ],
            "labels": [{"name": "gatekeeper:review-clean"}, {"name": "gatekeeper:approved"}],
            "files": [{"path": ".github/workflows/ci.yml"}],
        })

    def test_review_clean_label_removed_when_approve_has_no_ci_at_head(self) -> None:
        calls = []

        def fake_gh(*args):
            calls.append(args)
            if args[:2] == ("pr", "view"):
                return self._approve_at_head_payload([])
            return json.dumps([])

        with patch.object(review_queue, "gh", fake_gh):
            entry = summarize(3070, "fritzprix")
        self.assertEqual(entry["status"], "review")
        self.assertEqual(entry["reason"], review_queue.APPROVE_WITHOUT_GREEN_CI)
        self.assertTrue(entry["reviewCleanLabelRemoved"])
        self.assertIn(("pr", "edit", "3070", "--remove-label", "gatekeeper:review-clean"), calls)

    def test_review_clean_label_kept_when_approve_ci_is_pending(self) -> None:
        def fake_gh(*args):
            if args[:2] == ("pr", "view"):
                return self._approve_at_head_payload([
                    {"name": "Test (ubuntu-latest)", "conclusion": "SUCCESS"},
                    {"name": "Test (macos-15)", "status": "IN_PROGRESS"},
                ])
            if args[:2] == ("pr", "edit"):
                raise AssertionError("label must stay while CI is pending")
            return json.dumps([])

        with patch.object(review_queue, "gh", fake_gh):
            entry = summarize(3070, "fritzprix")
        self.assertEqual(entry["reason"], review_queue.APPROVE_WITHOUT_GREEN_CI)
        self.assertFalse(entry["reviewCleanLabelRemoved"])
        self.assertIn("gatekeeper:review-clean", entry["labels"])

    def test_review_clean_label_not_stale_after_approve_at_same_head(self) -> None:
        def fake_gh(*args):
            if args[:2] == ("pr", "view"):
                return json.dumps({
                    "number": 3070,
                    "title": "CI PR",
                    "body": "Fixes #3070",
                    "url": "https://github.com/fritzprix/libr-agent/pull/3070",
                    "headRefName": "feat/ci",
                    "headRefOid": "head-same",
                    "baseRefName": "dev/0.9.x",
                    "isDraft": False,
                    "mergeable": "MERGEABLE",
                    "createdAt": "2026-11-27T00:00:00Z",
                    "statusCheckRollup": [
                        {"name": "Test (ubuntu-latest)", "conclusion": "SUCCESS"},
                        {"name": "Test (windows-latest)", "conclusion": "SUCCESS"},
                        {"name": "Test (macos-15)", "conclusion": "SUCCESS"},
                        {"name": "Build (macos-15)", "conclusion": "SUCCESS"},
                    ],
                    "comments": [
                        {
                            "author": {"login": "fritzprix"},
                            "createdAt": "2026-11-27T01:00:00Z",
                            "body": "<!-- gatekeeper-loop: verdict=clean head=head-same base=dev/0.9.x -->",
                        },
                        {
                            "author": {"login": "fritzprix"},
                            "createdAt": "2026-11-27T01:30:00Z",
                            "body": "<!-- gatekeeper-loop: round=1 verdict=approve head=head-same base=dev/0.9.x -->",
                        },
                    ],
                    "labels": [{"name": "gatekeeper:review-clean"}, {"name": "gatekeeper:approved"}],
                    "files": [{"path": ".github/workflows/ci.yml"}],
                })
            return json.dumps([])

        with patch.object(review_queue, "gh", fake_gh):
            entry = summarize(3070, "fritzprix")
        self.assertEqual(entry["status"], "approved")
        self.assertFalse(entry["reviewCleanLabelRemoved"])

    def test_approve_stays_approved_when_pr_ci_skips_build(self) -> None:
        # PR CI runs Test on every OS and skips Build (ci.yml). That is green.
        def fake_gh(*args):
            if args[:2] == ("pr", "view"):
                return json.dumps({
                    "number": 3119,
                    "title": "CI PR",
                    "body": "Fixes #3111",
                    "url": "https://github.com/fritzprix/libr-agent/pull/3119",
                    "headRefName": "fix/ci",
                    "headRefOid": "head-same",
                    "baseRefName": "dev/0.9.x",
                    "isDraft": False,
                    "mergeable": "MERGEABLE",
                    "createdAt": "2026-11-27T00:00:00Z",
                    "statusCheckRollup": [
                        {"name": "Test (ubuntu-latest)", "status": "COMPLETED", "conclusion": "SUCCESS"},
                        {"name": "Test (windows-latest)", "status": "COMPLETED", "conclusion": "SUCCESS"},
                        {"name": "Test (macos-15)", "status": "COMPLETED", "conclusion": "SUCCESS"},
                        {"name": "Build", "status": "COMPLETED", "conclusion": "SKIPPED"},
                        {"name": "Build", "status": "COMPLETED", "conclusion": "SKIPPED"},
                    ],
                    "comments": [
                        {
                            "author": {"login": "fritzprix"},
                            "createdAt": "2026-11-27T01:00:00Z",
                            "body": "<!-- gatekeeper-loop: verdict=clean head=head-same base=dev/0.9.x -->",
                        },
                        {
                            "author": {"login": "fritzprix"},
                            "createdAt": "2026-11-27T01:30:00Z",
                            "body": "<!-- gatekeeper-loop: round=1 verdict=approve head=head-same base=dev/0.9.x -->",
                        },
                    ],
                    "labels": [{"name": "gatekeeper:review-clean"}, {"name": "gatekeeper:approved"}],
                    "files": [{"path": "src/app.ts"}],
                })
            return json.dumps([])

        with patch.object(review_queue, "gh", fake_gh):
            entry = summarize(3119, "fritzprix")
        self.assertEqual(entry["status"], "approved")
        self.assertNotEqual(entry["reason"], review_queue.APPROVE_WITHOUT_GREEN_CI)
        self.assertFalse(entry["reviewCleanLabelRemoved"])

    def test_review_clean_label_not_stale_after_nopush_worker_response(self) -> None:
        def fake_gh(*args):
            if args[:2] == ("pr", "view"):
                return json.dumps({
                    "number": 3070,
                    "title": "CI PR",
                    "body": "Fixes #3070",
                    "url": "https://github.com/fritzprix/libr-agent/pull/3070",
                    "headRefName": "feat/ci",
                    "headRefOid": "head-same",
                    "baseRefName": "dev/0.9.x",
                    "isDraft": False,
                    "mergeable": "MERGEABLE",
                    "createdAt": "2026-11-27T00:00:00Z",
                    "statusCheckRollup": [
                        {"name": "Test (ubuntu-latest)", "conclusion": "SUCCESS"},
                        {"name": "Test (windows-latest)", "conclusion": "SUCCESS"},
                    ],
                    "comments": [
                        {
                            "author": {"login": "fritzprix"},
                            "createdAt": "2026-11-27T01:00:00Z",
                            "body": "<!-- gatekeeper-loop: round=1 verdict=changes-requested head=head-same base=dev/0.9.x -->",
                        },
                        {
                            "author": {"login": "fritzprix"},
                            "createdAt": "2026-11-27T01:10:00Z",
                            "body": "<!-- gatekeeper-loop: verdict=clean head=head-same base=dev/0.9.x -->",
                        },
                        {
                            "author": {"login": "fritzprix"},
                            "createdAt": "2026-11-27T01:20:00Z",
                            "body": "<!-- worker-loop: response round=1 head=head-same -->",
                        },
                    ],
                    "labels": [{"name": "gatekeeper:review-clean"}],
                    "files": [{"path": ".github/workflows/ci.yml"}],
                })
            return json.dumps([])

        with patch.object(review_queue, "gh", fake_gh):
            entry = summarize(3070, "fritzprix")
        self.assertFalse(entry["reviewCleanLabelRemoved"])


def _pr_payload(number: int, checks: list[dict], comments: list[dict] | None = None) -> str:
    return json.dumps({
        "number": number,
        "title": "CI latest-run PR",
        "body": "latest check run",
        "url": f"https://github.com/fritzprix/libr-agent/pull/{number}",
        "headRefName": "feat/ci-latest",
        "headRefOid": "head1",
        "baseRefName": "dev/0.9.x",
        "isDraft": False,
        "mergeable": "MERGEABLE",
        "createdAt": "2026-11-27T00:00:00Z",
        "statusCheckRollup": checks,
        "comments": comments or [],
        "labels": [],
        "files": [{"path": "src/app.ts"}],
    })


class LatestCheckRunSummarizeTests(unittest.TestCase):
    def _summarize(self, checks: list[dict]) -> dict:
        def fake_gh(*args):
            if args[:2] == ("pr", "view"):
                return _pr_payload(3078, checks)
            return json.dumps([])

        with patch.object(review_queue, "gh", fake_gh):
            return summarize(3078, "fritzprix")

    def test_older_cancelled_then_newer_success_is_not_failing(self) -> None:
        entry = self._summarize([
            {
                "name": "Test (ubuntu-latest)",
                "conclusion": "CANCELLED",
                "startedAt": "2026-11-27T01:00:00Z",
                "completedAt": "2026-11-27T01:01:00Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/1/job/1",
            },
            {
                "name": "Test (ubuntu-latest)",
                "conclusion": "FAILURE",
                "startedAt": "2026-11-27T01:02:00Z",
                "completedAt": "2026-11-27T01:03:00Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/2/job/1",
            },
            {
                "name": "Test (ubuntu-latest)",
                "conclusion": "SUCCESS",
                "startedAt": "2026-11-27T01:05:00Z",
                "completedAt": "2026-11-27T01:07:00Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/3/job/1",
            },
            {
                "name": "Test (macos-15)",
                "conclusion": "SUCCESS",
                "startedAt": "2026-11-27T01:05:00Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/3/job/2",
            },
            {
                "name": "Build (macos-15)",
                "conclusion": "SUCCESS",
                "startedAt": "2026-11-27T01:06:00Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/3/job/3",
            },
        ])
        self.assertEqual(entry["ciFailing"], [])
        self.assertEqual(entry["ciPending"], [])

    def test_older_success_then_newer_in_progress_is_pending(self) -> None:
        entry = self._summarize([
            {
                "name": "Test (ubuntu-latest)",
                "conclusion": "SUCCESS",
                "startedAt": "2026-11-27T01:00:00Z",
                "completedAt": "2026-11-27T01:02:00Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/1/job/1",
            },
            {
                "name": "Test (ubuntu-latest)",
                "status": "IN_PROGRESS",
                "startedAt": "2026-11-27T01:05:00Z",
                "completedAt": "0001-01-01T00:00:00Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/2/job/1",
            },
        ])
        self.assertEqual(entry["ciFailing"], [])
        self.assertEqual(entry["ciPending"], ["Test (ubuntu-latest)"])

    def test_matrix_parent_cancelled_in_old_run_is_not_failing(self) -> None:
        entry = self._summarize([
            {
                "name": "Test",
                "conclusion": "CANCELLED",
                "startedAt": "2026-11-27T07:07:12Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/10/job/1",
            },
            {
                "name": "Build",
                "conclusion": "CANCELLED",
                "startedAt": "2026-11-27T07:07:12Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/10/job/2",
            },
            {
                "name": "Test (ubuntu-latest)",
                "conclusion": "SUCCESS",
                "startedAt": "2026-11-27T07:28:38Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/11/job/1",
            },
            {
                "name": "Test (macos-15)",
                "conclusion": "SUCCESS",
                "startedAt": "2026-11-27T07:30:01Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/11/job/2",
            },
            {
                "name": "Build (macos-15)",
                "conclusion": "SUCCESS",
                "startedAt": "2026-11-27T08:48:06Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/11/job/3",
            },
        ])
        self.assertEqual(entry["ciFailing"], [])
        self.assertEqual(entry["ciPending"], [])
        self.assertTrue(review_queue.has_passed_macos_check([
            {
                "name": "Test",
                "conclusion": "CANCELLED",
                "startedAt": "2026-11-27T07:07:12Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/10/job/1",
            },
            {
                "name": "Test (macos-15)",
                "conclusion": "SUCCESS",
                "startedAt": "2026-11-27T07:30:01Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/11/job/2",
            },
            {
                "name": "Build (macos-15)",
                "conclusion": "SUCCESS",
                "startedAt": "2026-11-27T08:48:06Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/11/job/3",
            },
        ]))

    def test_same_name_in_two_workflows_is_independent(self) -> None:
        entry = self._summarize([
            {
                "name": "test",
                "conclusion": "FAILURE",
                "startedAt": "2026-11-27T01:00:00Z",
                "workflowName": "Loop skill tests",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/30/job/1",
            },
            {
                "name": "test",
                "conclusion": "SUCCESS",
                "startedAt": "2026-11-27T01:00:00Z",
                "workflowName": "LibrAgent CI/CD",
                "detailsUrl": "https://github.com/fritzprix/libr-agent/actions/runs/31/job/1",
            },
        ])
        self.assertEqual(entry["ciFailing"], ["test"])
        self.assertEqual(entry["ciPending"], [])


if __name__ == "__main__":
    unittest.main()
