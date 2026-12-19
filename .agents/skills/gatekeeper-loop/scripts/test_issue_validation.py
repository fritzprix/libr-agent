#!/usr/bin/env python3
"""Tests for issue_validation (gh is mocked)."""
import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import issue_validation


def issue(number, labels, created="2026-10-30T00:00:00Z", state="OPEN", body="Finding.\n\nEvidence: a.py:1",
          comments=None, author="fritzprix", association="OWNER"):
    return {"number": number, "title": f"Issue {number}", "state": state, "body": body,
            "createdAt": created, "labels": [{"name": name} for name in labels],
            "comments": comments or [],
            "user": {"login": author}, "author_association": association}


class FakeGh:
    def __init__(self, issues, labels=("validated", "rejected"), me="fritzprix"):
        self.issues = {item["number"]: item for item in issues}
        self.labels = list(labels)
        self.me = me
        self.calls = []
        self.edited_bodies = {}

    def __call__(self, *args, stdin=None):
        self.calls.append(args)
        if args[:2] == ("issue", "list"):
            return json.dumps(list(self.issues.values()))
        if args[:2] == ("issue", "view"):
            return json.dumps(self.issues[int(args[2])])
        if args[:2] == ("api", "user"):
            return self.me + "\n"
        if args[0] == "api" and args[1].startswith("repos/{owner}/{repo}/issues/"):
            return json.dumps(self.issues[int(args[1].rsplit("/", 1)[-1])])
        if args[:2] == ("issue", "edit") and "--body-file" in args:
            self.edited_bodies[int(args[2])] = stdin
            return ""
        if args[:2] == ("issue", "edit") and "--add-label" in args:
            return ""
        if args[:2] == ("label", "list"):
            return json.dumps([{"name": n} for n in self.labels])
        if args[:2] == ("label", "create"):
            self.labels.append(args[2])
            return ""
        raise AssertionError(f"unexpected gh call: {args}")

    def added_labels(self):
        return [c[c.index("--add-label") + 1] for c in self.calls if "--add-label" in c]


class NextIssueTest(unittest.TestCase):
    def test_picks_oldest_unjudged_issue(self):
        fake = FakeGh([
            issue(3, ["auto:producer", "auto:security"], created="2026-10-29T00:00:00Z"),
            issue(1, ["auto:producer", "auto:e2e", "validated"], created="2026-10-01T00:00:00Z"),
            issue(2, ["auto:producer", "auto:uiux", "rejected"], created="2026-10-02T00:00:00Z"),
            issue(4, ["auto:producer", "auto:cleanup"], created="2026-10-30T00:00:00Z"),
        ])
        with patch.object(issue_validation, "gh", fake):
            picked = issue_validation.next_issue()
        self.assertEqual(picked["number"], 3)
        self.assertEqual(picked["task"], "security")

    def test_picks_unjudged_issue_without_producer_label(self):
        # #3616: any open issue without a verdict or `approved` is eligible,
        # and `gh issue list` is no longer filtered by `--label auto:producer`.
        fake = FakeGh([
            issue(5, ["auto:producer", "auto:e2e", "validated"], created="2026-10-01T00:00:00Z"),
            issue(6, ["bug"], created="2026-10-02T00:00:00Z"),
        ])
        with patch.object(issue_validation, "gh", fake):
            picked = issue_validation.next_issue()
        self.assertEqual(picked["number"], 6)
        self.assertEqual(picked["task"], "unknown")
        list_call = fake.calls[0]
        self.assertEqual(list_call[:3], ("issue", "list", "--state"))
        self.assertNotIn("--label", list_call)

    def test_judged_issues_are_skipped(self):
        fake = FakeGh([issue(1, ["auto:producer", "auto:e2e", "validated"]),
                       issue(2, ["auto:producer", "auto:e2e", "rejected"]),
                       issue(3, ["bug", "approved"])])
        out = io.StringIO()
        with patch.object(issue_validation, "gh", fake), contextlib.redirect_stdout(out):
            code = issue_validation.main(["next"])
        self.assertEqual(code, 1)
        self.assertEqual(out.getvalue().strip(), "NONE")

    def test_next_includes_issue_comments_with_author_date_and_body(self):
        comments = [
            {"author": {"login": "fritzprix"}, "createdAt": "2026-11-19T10:00:00Z",
             "body": "Keep this scoped to async_exec.rs."},
            {"author": {"login": "helper"}, "createdAt": "2026-11-19T11:00:00Z",
             "body": "Confirmed locally."},
        ]
        fake = FakeGh([issue(2907, ["auto:producer", "auto:regression"], comments=comments)])
        out = io.StringIO()
        with patch.object(issue_validation, "gh", fake), contextlib.redirect_stdout(out):
            code = issue_validation.main(["next"])
        self.assertEqual(code, 0)
        payload = json.loads(out.getvalue())
        self.assertEqual(payload["number"], 2907)
        self.assertEqual(
            payload["comments"],
            [
                {"author": "fritzprix", "createdAt": "2026-11-19T10:00:00Z",
                 "body": "Keep this scoped to async_exec.rs."},
                {"author": "helper", "createdAt": "2026-11-19T11:00:00Z",
                 "body": "Confirmed locally."},
            ],
        )
        # Ensure `gh issue list` requested the `comments` field.
        list_call = fake.calls[0]
        self.assertIn("comments", list_call[list_call.index("--json") + 1])


class NextIssueOwnerAuthorTest(unittest.TestCase):
    def test_skips_older_eligible_issues_from_external_authors(self):
        fake = FakeGh([
            issue(20, ["auto:producer", "auto:e2e"], created="2026-10-01T00:00:00Z",
                  author="stranger", association="NONE"),
            issue(21, ["bug"], created="2026-10-02T00:00:00Z",
                  author="first-timer", association="FIRST_TIME_CONTRIBUTOR"),
            issue(22, ["bug"], created="2026-10-03T00:00:00Z",
                  author="contrib", association="CONTRIBUTOR"),
            issue(23, ["bug"], created="2026-10-04T00:00:00Z"),
        ])
        with patch.object(issue_validation, "gh", fake):
            picked = issue_validation.next_issue()
        self.assertEqual(picked["number"], 23)

    def test_picks_member_collaborator_or_me(self):
        for author, association in (("maintainer", "MEMBER"),
                                    ("collab", "COLLABORATOR"),
                                    ("fritzprix", "NONE")):
            fake = FakeGh([issue(24, ["bug"], author=author, association=association)])
            with patch.object(issue_validation, "gh", fake):
                picked = issue_validation.next_issue()
            self.assertEqual(picked["number"], 24, msg=f"{author}/{association}")

    def test_returns_none_when_no_eligible_issue_has_an_owner_author(self):
        fake = FakeGh([issue(25, ["bug"], author="stranger", association="FIRST_TIME_CONTRIBUTOR")])
        with patch.object(issue_validation, "gh", fake):
            self.assertIsNone(issue_validation.next_issue())

    def test_rest_lookup_failure_raises_gh_error(self):
        class FailingGh(FakeGh):
            def __call__(self, *args, stdin=None):
                if args[0] == "api" and args[1] == "repos/{owner}/{repo}/issues/26":
                    raise issue_validation.GhError("gh api failed: HTTP 404")
                return super().__call__(*args, stdin=stdin)

        fake = FailingGh([issue(26, ["bug"], author="stranger", association="NONE")])
        with patch.object(issue_validation, "gh", fake):
            with self.assertRaises(issue_validation.GhError):
                issue_validation.next_issue()


class JudgeTest(unittest.TestCase):
    def run_judge(self, fake, number, verdict, reason="Confirmed at src/a.rs:10."):
        with patch.object(issue_validation, "gh", fake):
            return issue_validation.judge(number, verdict, reason)

    def test_validated_appends_evidence_and_adds_label(self):
        fake = FakeGh([issue(7, ["auto:producer", "auto:security"])])
        result = self.run_judge(fake, 7, "validated")
        self.assertEqual(fake.added_labels(), ["validated"])
        body = fake.edited_bodies[7]
        self.assertTrue(body.startswith("Finding.\n\nEvidence: a.py:1"))
        self.assertIn("verdict=validated", body)
        self.assertIn("Confirmed at src/a.rs:10.", body)
        self.assertEqual(result, {"issue": 7, "task": "security", "verdict": "validated"})

    def test_rejected_adds_rejected_label(self):
        fake = FakeGh([issue(8, ["auto:producer", "auto:security"])])
        self.run_judge(fake, 8, "rejected", reason="Already fixed in src/a.rs:12.")
        self.assertEqual(fake.added_labels(), ["rejected"])

    def test_already_judged_or_approved_issue_is_refused(self):
        for labels in (["auto:producer", "auto:e2e", "validated"],
                       ["bug", "rejected"],
                       ["bug", "approved"]):
            fake = FakeGh([issue(9, labels)])
            with self.assertRaises(ValueError, msg=labels):
                self.run_judge(fake, 9, "validated")
            self.assertEqual(fake.edited_bodies, {})
            self.assertEqual(fake.added_labels(), [])

    def test_validates_issue_without_producer_label(self):
        # #3616: issues filed without `auto:producer` are judged like any other.
        fake = FakeGh([issue(14, ["bug", "auto:e2e"])])
        result = self.run_judge(fake, 14, "validated")
        self.assertEqual(fake.added_labels(), ["validated"])
        self.assertIn("Gatekeeper validation: validated", fake.edited_bodies[14])
        self.assertEqual(result["verdict"], "validated")

    def test_closed_issue_is_refused(self):
        fake = FakeGh([issue(10, ["auto:producer", "auto:e2e"], state="CLOSED")])
        with self.assertRaises(ValueError):
            self.run_judge(fake, 10, "validated")

    def test_empty_reason_is_refused(self):
        fake = FakeGh([issue(11, ["auto:producer", "auto:e2e"])])
        with self.assertRaises(ValueError):
            self.run_judge(fake, 11, "validated", reason="  ")
        self.assertEqual(fake.calls, [])

    def test_never_approves_closes_or_comments(self):
        fake = FakeGh([issue(12, ["auto:producer", "auto:e2e"])], labels=())
        self.run_judge(fake, 12, "validated")
        self.assertNotIn("approved", fake.added_labels())
        used = {c[:2] for c in fake.calls}
        self.assertTrue(used <= {("issue", "view"), ("issue", "edit"), ("label", "list"),
                                 ("label", "create"), ("api", "user"),
                                 ("api", "repos/{owner}/{repo}/issues/12")})
        self.assertIn(("label", "create", "validated", "--description",
                       "Set by gatekeeper-loop issue validation"), fake.calls)

    def test_cli_judge_writes_no_local_state(self):
        with tempfile.TemporaryDirectory() as tmp:
            reason = Path(tmp) / "reason.md"
            reason.write_text("Confirmed at src/a.rs:10.", encoding="utf-8")
            fake = FakeGh([issue(13, ["auto:producer", "auto:doc-drift"])])
            with patch.object(issue_validation, "gh", fake), contextlib.redirect_stdout(io.StringIO()):
                code = issue_validation.main(["judge", "13", "--verdict", "rejected", "--reason-file", str(reason)])
            self.assertEqual(code, 0)
            self.assertEqual(fake.added_labels(), ["rejected"])
            self.assertEqual(sorted(p.name for p in Path(tmp).iterdir()), ["reason.md"])

    def test_external_author_issue_is_refused_without_change(self):
        fake = FakeGh([issue(30, ["auto:producer", "auto:e2e"], author="stranger", association="NONE")])
        with self.assertRaisesRegex(ValueError, r"#30.*not the owner or a collaborator"):
            self.run_judge(fake, 30, "validated")
        self.assertEqual(fake.edited_bodies, {})
        self.assertEqual(fake.added_labels(), [])

    def test_owner_author_issue_is_still_validated(self):
        fake = FakeGh([issue(31, ["auto:producer", "auto:e2e"])])
        result = self.run_judge(fake, 31, "validated")
        self.assertEqual(result["verdict"], "validated")
        self.assertEqual(fake.added_labels(), ["validated"])


if __name__ == "__main__":
    unittest.main()
