#!/usr/bin/env python3
"""Tests for the fixed loop marker kinds (issue #2994) and owner comments."""
from __future__ import annotations

import unittest

from comment_markers import (GATEKEEPER_VERDICTS, WORKER_KINDS, is_owner_author, owner_answer,
                             owner_comments, parse_markers)


def comment(body: str, login: str = "me", created: str = "t1", assoc: str = "NONE") -> dict:
    return {"author": {"login": login}, "authorAssociation": assoc, "createdAt": created, "body": body, "url": "u"}


class MarkerTests(unittest.TestCase):
    def test_fixed_sets(self):
        self.assertEqual(set(GATEKEEPER_VERDICTS), {"changes-requested", "approve", "clean", "escalate"})
        self.assertEqual(set(WORKER_KINDS), {"response", "needs-owner"})

    def test_unknown_kinds_and_verdicts_are_ignored(self):
        comments = [
            comment("<!-- gatekeeper-loop: verdict=ci-report head=sha1 -->"),
            comment("<!-- worker-loop: ci-attempt n=1 -->"),
            comment("<!-- worker-loop: reply reply-to=42 -->"),
        ]
        self.assertEqual(parse_markers(comments, "me"), ([], []))

    def test_markers_from_other_authors_or_not_at_the_start_are_ignored(self):
        comments = [
            comment("<!-- gatekeeper-loop: verdict=approve head=sha1 -->", login="other"),
            comment("> <!-- gatekeeper-loop: verdict=approve head=sha1 -->"),
            comment("Previous:\n<!-- worker-loop: response round=1 -->"),
        ]
        self.assertEqual(parse_markers(comments, "me"), ([], []))

    def test_fields_and_kinds_are_parsed(self):
        comments = [
            comment("\ufeff<!-- gatekeeper-loop: round=2 verdict=changes-requested head=sha1 base=dev/1 -->"),
            comment("<!-- worker-loop: response round=2 head=sha2 -->", created="t2"),
        ]
        verdicts, worker = parse_markers(comments, "me")
        self.assertEqual((verdicts[0]["verdict"], verdicts[0]["head"], verdicts[0]["round"]),
                         ("changes-requested", "sha1", "2"))
        self.assertEqual((worker[0]["kind"], worker[0]["createdAt"]), ("response", "t2"))


class OwnerAuthorTests(unittest.TestCase):
    def test_is_owner_author_matches_me_or_owner_association(self):
        self.assertTrue(is_owner_author("me", "NONE", "me"))
        self.assertTrue(is_owner_author("x", "OWNER", "me"))
        self.assertTrue(is_owner_author("x", "MEMBER", "me"))
        self.assertTrue(is_owner_author("x", "COLLABORATOR", "me"))

    def test_is_owner_author_rejects_external_authors(self):
        self.assertFalse(is_owner_author("x", "NONE", "me"))
        self.assertFalse(is_owner_author("x", "CONTRIBUTOR", "me"))
        self.assertFalse(is_owner_author("x", "FIRST_TIME_CONTRIBUTOR", "me"))
        self.assertFalse(is_owner_author("x", "FIRST_TIMER", "me"))
        self.assertFalse(is_owner_author("x", None, "me"))
        self.assertFalse(is_owner_author("", None, "me"))


class OwnerCommentTests(unittest.TestCase):
    def test_owner_comments_skip_markers_bots_and_outsiders(self):
        comments = [
            comment("<!-- worker-loop: response round=1 -->", created="t1"),
            comment("lgtm", login="ci[bot]", created="t2"),
            comment("drive-by", login="stranger", created="t3"),
            comment("keep a", login="maintainer", created="t4", assoc="MEMBER"),
            comment("shared account answer", created="t5"),
        ]
        self.assertEqual([c["createdAt"] for c in owner_comments(comments, "me")], ["t4", "t5"])
        self.assertEqual([c["createdAt"] for c in owner_comments(comments, "me", "t4")], ["t5"])

    def test_owner_answer_follows_the_latest_needs_owner_marker(self):
        comments = [
            comment("<!-- worker-loop: needs-owner -->", created="t1"),
            comment("(a)", created="t2"),
            comment("<!-- worker-loop: needs-owner -->", created="t3"),
        ]
        self.assertIsNone(owner_answer(comments, "me"))
        comments.append(comment("(b)", created="t4"))
        self.assertEqual(owner_answer(comments, "me")["createdAt"], "t4")
        self.assertIsNone(owner_answer([comment("no question", created="t1")], "me"))


if __name__ == "__main__":
    unittest.main()
