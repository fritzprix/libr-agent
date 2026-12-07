#!/usr/bin/env python3
"""Tests for issue_candidates: the `approved` gate, closing-PR detection,
`needs-owner` answers, and open dependencies."""
import json
import sys
import unittest
import unittest.mock
from pathlib import Path

_LOOP_SHARED = Path(__file__).resolve().parents[2] / "loop-shared" / "scripts"
if str(_LOOP_SHARED) not in sys.path:
    sys.path.insert(0, str(_LOOP_SHARED))

from issue_deps import DepsError

import issue_candidates


def reason(labels, assignees=(), me="me", number=1, closing=None):
    return issue_candidates.exclusion_reason(number, set(labels), list(assignees), me, closing or {})


def pr(number=1, title="", body="", head="fix/some-slug"):
    return {"number": number, "title": title, "body": body, "headRefName": head}


class ExclusionReasonTest(unittest.TestCase):
    def test_unapproved_issue_is_never_a_candidate(self):
        for labels in (["bug"], ["auto:producer"], ["auto:producer", "validated"], ["enhancement"]):
            self.assertEqual(reason(labels), "no 'approved' label", labels)

    def test_approved_label_is_enough(self):
        self.assertIsNone(reason(["approved"]))
        self.assertIsNone(reason(["bug", "approved"]))
        self.assertIsNone(reason(["auto:producer", "validated", "approved"]))

    def test_validated_alone_is_not_approval(self):
        self.assertIsNotNone(reason(["auto:producer", "validated"]))

    def test_closed_labels_still_apply_after_approval(self):
        for label in sorted(issue_candidates.EXCLUDED_LABELS):
            self.assertIn(label, reason(["approved", label]))

    def test_epic_and_auto_e2e_are_not_candidates(self):
        self.assertIn("epic", reason(["approved", "epic"]))
        self.assertIn("auto:e2e", reason(["approved", "auto:e2e"]))

    def test_rejected_is_not_a_candidate_even_with_approved(self):
        self.assertIn("rejected", reason(["approved", "rejected"]))

    def test_assignment_rules(self):
        self.assertIn("assigned to other", reason(["approved"], assignees=["other"]))
        self.assertIsNone(reason(["approved"], assignees=["me"]))
        self.assertIsNone(reason(["approved"], assignees=[]))

    def test_issue_covered_by_open_pr_is_excluded(self):
        found = reason(["approved"], number=3, closing={3: [7, 8]})
        self.assertIn("#7", found)
        self.assertIn("#8", found)
        self.assertIsNone(reason(["approved"], number=3, closing={4: [7]}))

    def test_issue_claimed_by_another_worker_is_excluded(self):
        found = issue_candidates.exclusion_reason(1, {"approved"}, [], "me", {}, claimed_by="worker-2")
        self.assertEqual(found, "claimed by worker-2")


def comment(body, at, login="me", association="NONE"):
    return {"author": {"login": login}, "authorAssociation": association, "body": body,
            "createdAt": at, "url": f"u-{at}"}


QUESTION = comment("<!-- worker-loop: needs-owner -->\nWhich one? (a) or (b)", "2026-01-01T00:00:00Z")


NOT_FOUND = "gh api failed: gh: Not Found (HTTP 404)"


def fake_gh(comments=(), blocked_by=(), blocked_by_error=None):
    """gh stand-in: issue comments and the blocked-by API.

    `blocked_by` entries are `{"number", "state"}` dicts as the dependency API
    returns them; `blocked_by_error` raises (default: no error, empty list).
    """
    def _gh(*args):
        if args[:2] == ("issue", "view"):
            return json.dumps({"comments": list(comments)})
        if args[0] == "api" and args[1].endswith("/dependencies/blocked_by"):
            if blocked_by_error:
                # Mirrors the helper: its own gh raises DepsError on failure.
                raise DepsError(blocked_by_error)
            return json.dumps(list(blocked_by))
        raise ValueError(f"Unexpected gh call: {args}")
    return _gh


def waiting(labels=("approved",), body="", **gh_kwargs):
    issue = {"number": 5, "body": body}
    return issue_candidates.waiting_reason(issue, set(labels), "me", fake_gh(**gh_kwargs))


class WaitingReasonTest(unittest.TestCase):
    def test_free_issue_does_not_wait(self):
        self.assertEqual(waiting(), (None, None))

    def test_open_api_blocker_blocks_and_closed_does_not(self):
        api_blockers = [{"number": 9, "state": "open"}, {"number": 8, "state": "closed"}]
        self.assertEqual(waiting(blocked_by=api_blockers)[0], "blocked by open #9")
        self.assertEqual(waiting(blocked_by=[{"number": 9, "state": "closed"}]), (None, None))

    def test_body_text_dependency_lines_are_ignored(self):
        self.assertEqual(waiting(body="Depends on #7 and #8"), (None, None))
        self.assertEqual(waiting(body="Blocked by #9"), (None, None))

    def test_blocked_by_failure_is_raised(self):
        with self.assertRaises(issue_candidates.GhError):
            waiting(blocked_by_error="gh api failed: API rate limit exceeded (HTTP 403)")

    def test_unanswered_needs_owner_waits(self):
        reason, answer = waiting(labels=("approved", "needs-owner"), comments=[QUESTION])
        self.assertIn("needs-owner", reason)
        self.assertIsNone(answer)

    def test_loop_comments_after_the_question_are_not_answers(self):
        later = comment("<!-- gatekeeper-loop: issue-validation -->\nok", "2026-01-02T00:00:00Z")
        self.assertIsNotNone(waiting(labels=("approved", "needs-owner"), comments=[QUESTION, later])[0])

    def test_owner_answer_resumes_the_issue(self):
        answer = comment("Go with (a).", "2026-01-02T00:00:00Z")
        reason, found = waiting(labels=("approved", "needs-owner"), comments=[QUESTION, answer])
        self.assertIsNone(reason)
        self.assertEqual(found["url"], answer["url"])

    def test_outsider_comment_is_not_an_answer(self):
        outsider = comment("Do (b)!", "2026-01-02T00:00:00Z", login="stranger")
        member = comment("Do (a).", "2026-01-03T00:00:00Z", login="maint", association="MEMBER")
        self.assertIsNotNone(waiting(labels=("approved", "needs-owner"), comments=[QUESTION, outsider])[0])
        self.assertIsNone(waiting(labels=("approved", "needs-owner"), comments=[QUESTION, outsider, member])[0])

    def test_answered_issue_still_waits_on_open_blocker(self):
        answer = comment("Go with (a).", "2026-01-02T00:00:00Z")
        reason, found = waiting(labels=("approved", "needs-owner"), comments=[QUESTION, answer],
                                blocked_by=[{"number": 7, "state": "open"}])
        self.assertEqual(reason, "blocked by open #7")
        self.assertIsNotNone(found)


class ClosingRefsTest(unittest.TestCase):
    def test_closing_keyword_in_title(self):
        self.assertEqual(issue_candidates.closing_refs(pr(title="Fix #12 crash")), {12})

    def test_closing_keywords_in_body(self):
        body = "fixes #12\nFixed #13\nresolves #14\nclosed #15\nCloses #16"
        self.assertEqual(issue_candidates.closing_refs(pr(body=body)), {12, 13, 14, 15, 16})

    def test_plain_mention_is_not_a_close(self):
        self.assertEqual(issue_candidates.closing_refs(pr(body="Related to #12, see #13.")), set())

    def test_branch_number_counts_as_a_close(self):
        self.assertEqual(issue_candidates.closing_refs(pr(head="fix/keychain-fallback-stale-2588")), {2588})

    def test_missing_body_is_safe(self):
        self.assertEqual(issue_candidates.closing_refs(pr(title="Fixes #9", body=None)), {9})


class ClosingPrMapTest(unittest.TestCase):
    def test_maps_each_issue_to_its_closing_prs(self):
        prs = [pr(7, title="Fixes #12"), pr(8, body="Closes #12 and fixes #13")]
        self.assertEqual(issue_candidates.closing_pr_map(prs), {12: [7, 8], 13: [8]})

    def test_no_prs_maps_to_nothing(self):
        self.assertEqual(issue_candidates.closing_pr_map([]), {})


class ClosingPrsTest(unittest.TestCase):
    def closing(self, *prs):
        by_state = {"OPEN": [], "MERGED": []}
        for n, issue, state in prs:
            entry = {
                **pr(n, body=f"Fixes #{issue}"),
                "state": state,
                "mergedAt": "2026-06-01T00:00:00Z",
            }
            if state in by_state:
                by_state[state].append(entry)

        def fake(*args):
            state = args[args.index("--state") + 1]
            if state == "open":
                return json.dumps(by_state["OPEN"])
            if state == "merged":
                return json.dumps(by_state["MERGED"])
            raise AssertionError(f"unexpected --state {state}: {args}")

        with unittest.mock.patch.object(issue_candidates, "gh", side_effect=fake):
            return issue_candidates.closing_pr_map(issue_candidates.list_closing_prs())

    def test_open_issue_with_merged_pr_is_excluded(self):
        self.assertIn("#7", reason(["approved"], number=3, closing=self.closing((7, 3, "MERGED"))))

    def test_open_issue_with_open_pr_is_excluded(self):
        self.assertIn("#7", reason(["approved"], number=3, closing=self.closing((7, 3, "OPEN"))))

    def test_open_issue_with_closed_unmerged_pr_is_a_candidate(self):
        self.assertIsNone(reason(["approved"], number=3, closing=self.closing((7, 3, "CLOSED"))))

    def test_open_pr_survives_100_newer_merged_prs(self):
        """G1.1: open and merged use separate --limit 100 queries."""
        open_listed = [{**pr(7, body="Fixes #3"), "state": "OPEN", "mergedAt": None}]
        merged_listed = [
            {**pr(1000 + i, body=f"Fixes #{2000 + i}"), "state": "MERGED",
             "mergedAt": "2026-12-01T00:00:00Z"}
            for i in range(100)
        ]
        seen_states: list[str] = []

        def fake(*args):
            state = args[args.index("--state") + 1]
            seen_states.append(state)
            if state == "open":
                return json.dumps(open_listed)
            if state == "merged":
                return json.dumps(merged_listed)
            raise AssertionError(args)

        with unittest.mock.patch.object(issue_candidates, "gh", side_effect=fake):
            listed = issue_candidates.list_closing_prs()
        self.assertEqual(seen_states, ["open", "merged"])
        self.assertEqual(len(listed), 101)
        self.assertIn(7, {p["number"] for p in listed})
        closing = issue_candidates.closing_pr_map(listed)
        self.assertIn(7, closing[3])


class CoveringMergedPrTest(unittest.TestCase):
    """Merged PR covers unless the issue has a reopened event after mergedAt."""

    def test_merged_pr_covers_without_reopened_event(self):
        prs = [{**pr(7, body="Fixes #3"), "state": "MERGED", "mergedAt": "2026-06-02T00:00:00Z"}]
        with unittest.mock.patch.object(issue_candidates, "reopened_event_times", return_value=[]):
            covering = issue_candidates.covering_prs_for_issues(prs, {3})
        self.assertEqual(covering, {3: [7]})

    def test_reopened_after_merge_drops_cover(self):
        prs = [{**pr(7, body="Fixes #3"), "state": "MERGED", "mergedAt": "2026-06-01T00:00:00Z"}]
        with unittest.mock.patch.object(
            issue_candidates, "reopened_event_times", return_value=["2026-06-03T00:00:00Z"]
        ):
            covering = issue_candidates.covering_prs_for_issues(prs, {3})
        self.assertEqual(covering, {})

    def test_open_pr_covers_without_events_lookup(self):
        prs = [{**pr(7, body="Fixes #3"), "state": "OPEN", "mergedAt": None}]
        with unittest.mock.patch.object(
            issue_candidates, "reopened_event_times", side_effect=AssertionError("no events")
        ):
            covering = issue_candidates.covering_prs_for_issues(prs, {3})
        self.assertEqual(covering, {3: [7]})


class ReopenedEventTimesTest(unittest.TestCase):
    """G5.1: paginate events; parse one timestamp per line across pages."""

    def test_paginate_reads_reopened_on_a_later_page(self):
        seen: list[tuple] = []

        def fake(*args):
            seen.append(args)
            self.assertIn("--paginate", args)
            self.assertIn(
                '.[] | select(.event == "reopened") | .created_at',
                args,
            )
            # First page empty of reopens; later page yields the reopen (line-based).
            return "2026-06-02T00:00:00Z\n"

        with unittest.mock.patch.object(issue_candidates, "gh", side_effect=fake):
            times = issue_candidates.reopened_event_times(3)
        self.assertEqual(times, ["2026-06-02T00:00:00Z"])
        self.assertTrue(any("--paginate" in call for call in seen))


class ListCandidatesCoveringTest(unittest.TestCase):
    """Owner rule through list_candidates: reopened events, not updatedAt."""

    def _issue(self, number, updated_at):
        return {
            "number": number,
            "title": f"issue {number}",
            "body": "",
            "labels": [{"name": "approved"}],
            "assignees": [],
            "url": f"https://example/{number}",
            "updatedAt": updated_at,
        }

    @staticmethod
    def _events_path(args):
        for arg in args:
            if isinstance(arg, str) and "/issues/" in arg and arg.endswith("/events"):
                return arg
        return None

    def candidates_for(self, issues, open_prs=(), merged_prs=(), events_by_issue=None):
        events_by_issue = events_by_issue or {}
        event_calls: list[int] = []

        def fake(*args):
            if args[:2] == ("api", "user"):
                return "me\n"
            if args[:3] == ("issue", "list", "--state"):
                return json.dumps(list(issues))
            if args[:2] == ("pr", "list"):
                state = args[args.index("--state") + 1]
                if state == "open":
                    return json.dumps(list(open_prs))
                if state == "merged":
                    return json.dumps(list(merged_prs))
            events_path = self._events_path(args)
            if args[0] == "api" and events_path is not None:
                self.assertIn("--paginate", args)
                number = int(events_path.split("/issues/", 1)[1].split("/", 1)[0])
                event_calls.append(number)
                # Line-based jq output across pages.
                return "\n".join(events_by_issue.get(number, [])) + (
                    "\n" if events_by_issue.get(number) else ""
                )
            if args[0] == "api" and any(isinstance(a, str) and a.endswith("/sub_issues") for a in args):
                return "[]"
            if args[0] == "api" and any(
                isinstance(a, str) and a.endswith("/dependencies/blocked_by") for a in args
            ):
                return "[]"
            raise ValueError(f"Unexpected gh call: {args}")

        with unittest.mock.patch.object(issue_candidates, "gh", side_effect=fake), \
             unittest.mock.patch.object(issue_candidates.worker_claims, "load_claims", return_value={}):
            return issue_candidates.list_candidates("worker"), event_calls

    def test_merged_pr_covers_when_updated_after_merge_without_reopen(self):
        # Owner (a): issue touched after mergedAt, no reopened event → still covered.
        issues = [self._issue(3, "2026-06-03T00:00:00Z")]
        merged = [{**pr(7, body="Fixes #3"), "state": "MERGED", "mergedAt": "2026-06-01T00:00:00Z"}]
        (candidates, excluded), event_calls = self.candidates_for(
            issues, merged_prs=merged, events_by_issue={3: []}
        )
        self.assertEqual(candidates, [])
        self.assertEqual(excluded[0]["number"], 3)
        self.assertIn("#7", excluded[0]["reason"])
        self.assertEqual(event_calls, [3])

    def test_merged_pr_with_reopened_after_merge_is_candidate(self):
        # Owner (b): reopened event after mergedAt → candidate.
        issues = [self._issue(3, "2026-06-03T00:00:00Z")]
        merged = [{**pr(7, body="Fixes #3"), "state": "MERGED", "mergedAt": "2026-06-01T00:00:00Z"}]
        (candidates, excluded), event_calls = self.candidates_for(
            issues, merged_prs=merged, events_by_issue={3: ["2026-06-02T00:00:00Z"]}
        )
        self.assertEqual([c["number"] for c in candidates], [3])
        self.assertEqual(excluded, [])
        self.assertEqual(event_calls, [3])

    def test_no_merged_closing_pr_makes_no_events_call(self):
        issues = [self._issue(3, "2026-06-03T00:00:00Z"), self._issue(5, "2026-06-03T00:00:00Z")]
        open_prs = [{**pr(7, body="Fixes #3"), "state": "OPEN", "mergedAt": None}]
        (candidates, excluded), event_calls = self.candidates_for(issues, open_prs=open_prs)
        self.assertEqual(event_calls, [])
        self.assertEqual([c["number"] for c in candidates], [5])
        self.assertEqual(excluded[0]["number"], 3)

    def test_reopened_on_later_page_makes_candidate(self):
        # G5.1: reopen only on a later page (line after earlier empty pages).
        issues = [self._issue(3, "2026-06-03T00:00:00Z")]
        merged = [{**pr(7, body="Fixes #3"), "state": "MERGED", "mergedAt": "2026-06-01T00:00:00Z"}]
        (candidates, excluded), event_calls = self.candidates_for(
            issues, merged_prs=merged, events_by_issue={3: ["2026-06-02T12:00:00Z"]}
        )
        self.assertEqual([c["number"] for c in candidates], [3])
        self.assertEqual(excluded, [])
        self.assertEqual(event_calls, [3])


class ParentIssueExclusionTest(unittest.TestCase):
    """Issue #3030: parent issues with sub-issues are excluded even without `epic` label."""

    def test_parent_with_open_sub_issues_is_excluded_naming_sub_issues(self):
        reason = issue_candidates.exclusion_reason(
            3022, {"approved"}, [], "me", {},
            run_gh=lambda *a: "[3010, 3011]",
        )
        self.assertIsNotNone(reason)
        self.assertIn("#3010", reason)
        self.assertIn("#3011", reason)

    def test_parent_with_all_closed_sub_issues_is_still_excluded(self):
        # The sub-issues endpoint returns both open and closed children; any child excludes the parent.
        reason = issue_candidates.exclusion_reason(
            2900, {"approved"}, [], "me", {},
            run_gh=lambda *a: "[2901, 2902]",
        )
        self.assertIsNotNone(reason)
        self.assertIn("#2901", reason)
        self.assertIn("#2902", reason)

    def test_epic_label_without_sub_issues_is_still_excluded(self):
        called = []
        reason = issue_candidates.exclusion_reason(
            2920, {"approved", "epic"}, [], "me", {},
            run_gh=lambda *a: called.append(a) or "[]",
        )
        self.assertEqual(reason, "label: epic")
        self.assertEqual(called, [])


if __name__ == "__main__":
    unittest.main()
