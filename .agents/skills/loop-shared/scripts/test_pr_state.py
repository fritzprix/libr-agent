#!/usr/bin/env python3
"""Tests for pr_state: the one decider for both loops.

CI fixtures in fixtures/ are real `gh pr view N --json statusCheckRollup`
output from this repository. On PRs the `Build` job is skipped, and opened,
synchronize, and other label events add runs where every job is skipped.
#3129 and #3130 were recorded while CI ran. #3077 has a failed check
(`Loop skill tests`, windows) in its latest run; `failed_ci_rollup` reports that
run as the main CI workflow.
"""
import copy
import json
import unittest
from pathlib import Path
from unittest.mock import patch

import pr_state

FIXTURES = Path(__file__).resolve().parent / "fixtures"
ME = "owner"
HEAD = "2937839c345e8cc8ee512df98dff5d0d4f510aa6"
OLD = "ba0de919c8d21494b90ac31e3b151dfabe2422e7"
# PR 3122: clean marker at 11:45:13Z; the labeled CI run started 11:45:20Z and finished 12:52:44Z.
CLEAN_AT = "2026-11-29T11:45:13Z"


def rollup(pr: int) -> list[dict]:
    return json.loads((FIXTURES / f"rollup_pr{pr}.json").read_text(encoding="utf-8"))


def failed_ci_rollup() -> list[dict]:
    """The failed `Loop skill tests` run of #3077, reported as the main CI workflow."""
    return [{**c, "workflowName": pr_state.CI_WORKFLOW} for c in rollup(3077)
            if c["workflowName"] == "Loop skill tests"]


def marker(at, text, extra=""):
    return {"author": {"login": ME}, "authorAssociation": "OWNER", "createdAt": at,
            "body": f"<!-- {text} -->\n\nbody\n{extra}", "url": f"https://example.invalid/{at}"}


def plain(at, body="Owner note.", author=ME, assoc="OWNER"):
    return {"author": {"login": author}, "authorAssociation": assoc, "createdAt": at, "body": body}


def verdict(at, kind, head=HEAD, rnd=1):
    return marker(at, f"gatekeeper-loop: round={rnd} verdict={kind} head={head} base=dev/0.9.x")


def response(at, rnd=1, lines="", head=HEAD):
    return marker(at, f"worker-loop: response round={rnd} head={head}", lines)


def pr(comments=(), checks=None, labels=(), mergeable="MERGEABLE"):
    return {
        "number": 3122, "title": "PR", "url": "https://example.invalid/pr/3122", "body": "Fixes #1",
        "headRefName": "fix/x-1", "headRefOid": HEAD, "baseRefName": "dev/0.9.x", "isDraft": False,
        "mergeable": mergeable, "statusCheckRollup": rollup(3133) if checks is None else checks,
        "comments": list(comments), "labels": [{"name": n} for n in labels],
    }


def decide(data, blockers=()):
    return pr_state.decide(data, ME, list(blockers))[0]


class UpdateRuleTest(unittest.TestCase):
    """Any update after the last verdict is the gatekeeper's: review."""

    def test_never_reviewed(self):
        self.assertEqual(decide(pr()), "review")

    def test_new_head_after_a_clean_verdict(self):
        self.assertEqual(decide(pr([verdict("2026-11-29T10:00:00Z", "clean", OLD)])), "review")

    def test_worker_done(self):
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested"), response("2026-11-29T10:30:00Z")]
        self.assertEqual(decide(pr(comments, labels=["worker:done"])), "review")

    def test_owner_comment_after_clean_goes_to_the_gatekeeper(self):
        comments = [verdict("2026-11-29T10:00:00Z", "clean"), plain("2026-11-29T11:00:00Z")]
        self.assertEqual(decide(pr(comments)), "review")

    def test_owner_answer_to_needs_owner_goes_back_to_the_worker(self):
        # The worker asked during changes-requested; it reads the owner answer and continues.
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested"),
                    marker("2026-11-29T10:10:00Z", "worker-loop: needs-owner")]
        self.assertEqual(decide(pr(comments, labels=["needs-owner"])), "wait-owner")
        comments.append(plain("2026-11-29T11:00:00Z", "(a)"))
        self.assertEqual(decide(pr(comments, labels=["needs-owner"])), "address-gatekeeper")

    def test_ci_passed_after_clean_is_review(self):
        self.assertEqual(decide(pr([verdict(CLEAN_AT, "clean")], rollup(3122))), "review")

    def test_ci_finished_alone_is_not_an_update_after_other_verdicts(self):
        # #3122 live: green CI at 12:52Z, then changes-requested at 13:15Z.
        comments = [verdict("2026-11-29T13:15:51Z", "changes-requested", rnd=3)]
        self.assertEqual(decide(pr(comments, rollup(3122))), "address-gatekeeper")
        self.assertEqual(decide(pr([verdict(CLEAN_AT, "approve")], rollup(3122))), "wait-human")

    def test_label_runs_where_every_job_skipped_are_not_updates(self):
        # #3133: three all-skipped runs from label and push events, after the verdict.
        self.assertEqual(decide(pr([verdict("2026-11-29T12:00:00Z", "clean")], rollup(3133))), "wait-ci")


class ChangesRequestedTest(unittest.TestCase):
    """CI runs only after `clean`. A later `changes-requested` replaces it: the worker acts at once."""

    def test_running_ci_from_the_replaced_clean_is_ignored(self):
        # #3162: clean at 10:05Z started CI, changes-requested at 10:28Z on the same head.
        comments = [verdict("2026-11-30T10:05:00Z", "clean"), verdict("2026-11-30T10:28:00Z", "changes-requested")]
        for number in (3129, 3130):
            with self.subTest(pr=number):
                self.assertEqual(decide(pr(comments, rollup(number))), "address-gatekeeper")

    def test_owner_comment_after_changes_requested_goes_to_the_worker(self):
        # #3112 and #3162: the worker reads the owner decision when it addresses the verdict.
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested"), plain("2026-11-29T11:00:00Z")]
        self.assertEqual(decide(pr(comments)), "address-gatekeeper")
        self.assertEqual(decide(pr(comments, rollup(3129))), "address-gatekeeper")

    def test_worker_done_then_running_ci_waits(self):
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested"), response("2026-11-29T10:30:00Z")]
        self.assertEqual(decide(pr(comments, rollup(3129), labels=["worker:done"])), "wait-ci")

    def test_response_at_the_head_without_worker_done_gives_the_pr_back(self):
        # #3540: a response marker at the current head is itself a valid answer;
        # the label is no longer the only way back to the gatekeeper.
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested"), response("2026-11-29T10:30:00Z")]
        self.assertEqual(decide(pr(comments)), "review")

    def test_response_with_a_short_sha_at_the_head_counts(self):
        # #3540: workers routinely write short SHAs in the response marker.
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested"),
                    marker("2026-11-29T10:30:00Z", f"worker-loop: response round=1 head={HEAD[:9]}")]
        self.assertEqual(decide(pr(comments)), "review")

    def test_response_before_the_verdict_does_not_count(self):
        comments = [response("2026-11-29T09:00:00Z"),
                    verdict("2026-11-29T10:00:00Z", "changes-requested")]
        self.assertEqual(decide(pr(comments)), "address-gatekeeper")

    def test_response_without_a_head_does_not_count(self):
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested"),
                    marker("2026-11-29T10:30:00Z", "worker-loop: response round=1")]
        self.assertEqual(decide(pr(comments)), "address-gatekeeper")

    def test_response_at_an_old_head_does_not_unlock_a_new_head(self):
        # #3473 protection kept (#3540): a WIP push after the response is
        # still the worker's until it answers at the new head or labels it.
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested", OLD),
                    response("2026-11-29T10:30:00Z", head=OLD)]
        self.assertEqual(decide(pr(comments)), "address-gatekeeper")

    def test_new_head_without_worker_done_stays_with_the_worker(self):
        # #3473: nine verdict rounds on WIP pushes. A push without worker:done
        # is not an update while the changes-requested verdict stands.
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested", OLD)]
        self.assertEqual(decide(pr(comments)), "address-gatekeeper")

    def test_owner_comment_on_a_new_head_goes_to_the_gatekeeper(self):
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested", OLD),
                    plain("2026-11-29T11:00:00Z")]
        self.assertEqual(decide(pr(comments)), "review")

    def test_worker_done_on_a_new_head_goes_to_the_gatekeeper(self):
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested", OLD)]
        self.assertEqual(decide(pr(comments, labels=["worker:done"])), "review")

    def test_worker_done_before_the_verdict_is_ignored(self):
        # The gatekeeper removes worker:done with changes-requested; a later add is the answer.
        comments = [verdict("2026-11-29T10:00:00Z", "clean"), verdict("2026-11-29T11:00:00Z", "changes-requested")]
        self.assertEqual(decide(pr(comments)), "address-gatekeeper")
        self.assertEqual(decide(pr(comments, labels=["worker:done"])), "review")

    def test_worker_done_after_any_verdict_is_review(self):
        at = "2026-11-29T13:00:00Z"
        for kind in ("changes-requested", "clean", "approve", "escalate"):
            with self.subTest(kind=kind):
                self.assertEqual(decide(pr([verdict(at, kind)], rollup(3133), labels=["worker:done"])), "review")

    def test_clean_ci_approve_does_not_loop(self):
        # Each verdict removes worker:done, so clean -> CI passes -> approve -> wait-human.
        self.assertEqual(decide(pr([verdict(CLEAN_AT, "clean")], rollup(3133))), "wait-ci")
        self.assertEqual(decide(pr([verdict(CLEAN_AT, "clean")], rollup(3122))), "review")
        self.assertEqual(decide(pr([verdict(CLEAN_AT, "clean"), verdict("2026-11-29T13:00:00Z", "approve")],
                                   rollup(3122))), "wait-human")


class WorkerDoneLabelDocsTest(unittest.TestCase):
    """The loops set the label through gh in their skills; check those commands are there."""

    SKILLS = Path(__file__).resolve().parents[2]

    def test_worker_adds_worker_done(self):
        text = (self.SKILLS / "worker-loop" / "SKILL.md").read_text(encoding="utf-8")
        self.assertIn("gh pr edit N --add-label worker:done", text)
        for action in ("`fix-ci`", "`address-gatekeeper`", "`resolve-conflict`", "create-pr"):
            line = next(l for l in text.splitlines() if action in l and l.lstrip().startswith("- "))
            self.assertIn("worker:done", line, action)

    def test_gatekeeper_removes_worker_done_with_every_verdict(self):
        text = (self.SKILLS / "gatekeeper-loop" / "SKILL.md").read_text(encoding="utf-8")
        for label in ("changes-requested", "review-clean", "approved", "escalated"):
            with self.subTest(label=label):
                line = next(l for l in text.splitlines() if f"--add-label gatekeeper:{label} " in l)
                self.assertIn("worker:done", line.split(f"--add-label gatekeeper:{label} ", 1)[1].split("`", 1)[0])

    def test_failing_ci_still_comes_first(self):
        self.assertEqual(decide(pr([verdict(CLEAN_AT, "changes-requested")], failed_ci_rollup())), "fix-ci")


class FailingCiTest(unittest.TestCase):
    """Failing CI on the head goes straight to the worker."""

    def test_failing_ci_goes_to_the_worker_after_any_verdict(self):
        for kind in ("clean", "approve", "changes-requested", "escalate"):
            with self.subTest(kind=kind):
                self.assertEqual(decide(pr([verdict(CLEAN_AT, kind)], failed_ci_rollup())), "fix-ci")
        self.assertEqual(decide(pr([], failed_ci_rollup())), "fix-ci")

    def test_needs_owner_does_not_hide_failing_ci(self):
        comments = [verdict(CLEAN_AT, "clean"), marker("2026-11-29T12:00:00Z", "worker-loop: needs-owner")]
        self.assertEqual(decide(pr(comments, failed_ci_rollup(), labels=["needs-owner"])), "fix-ci")

    def test_open_blocker_does_not_hide_failing_ci(self):
        self.assertEqual(decide(pr([verdict(CLEAN_AT, "clean")], failed_ci_rollup()), blockers=[3124]), "fix-ci")

    def test_failing_ci_is_not_a_gatekeeper_update(self):
        # An owner comment after the verdict does not take failing CI away from the worker.
        comments = [verdict(CLEAN_AT, "clean"), plain("2026-11-29T12:00:00Z")]
        self.assertEqual(decide(pr(comments, failed_ci_rollup())), "fix-ci")

    def test_entry_lists_the_failed_check(self):
        data = {**pr([verdict(CLEAN_AT, "clean")], failed_ci_rollup()), "body": ""}
        with patch.object(pr_state, "gh", lambda *a, **k: json.dumps(data)):
            entry = pr_state.summarize(3122, ME)
        self.assertEqual((entry["action"], entry["ciFailing"]), ("fix-ci", ["test (windows-latest)"]))


class AuxWorkflowTest(unittest.TestCase):
    """UI snapshot and Build check are watched head checks: a failure goes to
    the worker, an in-progress run waits, and ciRan stays tied to ci.yml."""

    WORKFLOWS = Path(__file__).resolve().parents[4] / ".github" / "workflows"

    SNAPSHOT = [{"__typename": "CheckRun", "name": f"Snapshot ({os})", "workflowName": "UI snapshot",
                 "status": "COMPLETED", "conclusion": conclusion, "startedAt": "2026-11-29T12:00:00Z"}
                for os, conclusion in (("ubuntu-latest", "SUCCESS"), ("macos-15", "FAILURE"))]
    RUNNING = [{**SNAPSHOT[0], "status": "IN_PROGRESS", "conclusion": ""}]

    @staticmethod
    def build(name, conclusion="", status="COMPLETED", started="2026-11-29T12:00:00Z", run_id=41):
        return {"__typename": "CheckRun", "name": name, "workflowName": "Build check",
                "status": status, "conclusion": conclusion, "startedAt": started,
                "detailsUrl": f"https://github.com/fritzprix/libr-agent/actions/runs/{run_id}/job/1"}

    def test_workflow_names_match_the_workflow_files(self):
        for workflow, name in ((pr_state.CI_WORKFLOW, "ci.yml"),
                               (pr_state.SNAPSHOT_WORKFLOW, "ui-snapshot.yml"),
                               (pr_state.BUILD_CHECK_WORKFLOW, "build-check.yml")):
            with self.subTest(workflow=workflow):
                self.assertIn(f"name: {workflow}",
                              (self.WORKFLOWS / name).read_text(encoding="utf-8").splitlines())

    def test_failed_snapshot_goes_to_the_worker(self):
        clean = [verdict(CLEAN_AT, "clean")]
        self.assertEqual(decide(pr([], self.SNAPSHOT)), "fix-ci")
        self.assertEqual(decide(pr(clean, self.SNAPSHOT)), "fix-ci")
        self.assertEqual(decide(pr(clean, rollup(3122) + self.SNAPSHOT)), "fix-ci")

    def test_running_snapshot_waits(self):
        clean = [verdict(CLEAN_AT, "clean")]
        self.assertEqual(decide(pr([], self.RUNNING)), "wait-ci")
        self.assertEqual(decide(pr(clean, self.RUNNING)), "wait-ci")
        self.assertEqual(decide(pr(clean, rollup(3122) + self.RUNNING)), "wait-ci")

    def test_failed_build_check_beats_running_main_ci(self):
        # #3488: the auxiliary failure must reach the worker while ci.yml runs.
        checks = rollup(3129) + [self.build("Check (windows-latest)", "FAILURE")]
        self.assertEqual(decide(pr([verdict(CLEAN_AT, "clean")], checks)), "fix-ci")

    def test_running_build_check_waits(self):
        checks = rollup(3122) + [self.build("Check (macos-15)", "", status="IN_PROGRESS")]
        self.assertEqual(decide(pr([verdict(CLEAN_AT, "clean")], checks)), "wait-ci")

    def test_build_check_keeps_the_latest_run_per_os(self):
        # An older failed windows dispatch must not shadow a newer passed one,
        # and a separate macos failure is preserved.
        checks = [self.build("Check (windows-latest)", "FAILURE", started="2026-11-29T10:00:00Z", run_id=41),
                  self.build("Check (windows-latest)", "SUCCESS", started="2026-11-29T12:00:00Z", run_id=42),
                  self.build("Check (macos-15)", "FAILURE", started="2026-11-29T11:00:00Z", run_id=43)]
        self.assertEqual(decide(pr([], checks)), "fix-ci")
        data = {**pr([], checks), "body": ""}

        def fake_gh(*args, **_kwargs):
            # summarize loads auxChecks from the Actions API; serve the same Build check runs there.
            if args[0] == "api" and "/actions/runs?head_sha=" in args[1]:
                return json.dumps({"workflow_runs": [
                    {"id": run_id, "name": "Build check", "status": "completed", "conclusion": "success",
                     "created_at": "2026-11-29T10:00:00Z"} for run_id in (41, 42, 43)]})
            if args[0] == "api" and args[1].endswith("/jobs?per_page=100"):
                run_id = int(args[1].split("/actions/runs/")[1].split("/")[0])
                return json.dumps({"jobs": [
                    {"name": c["name"], "status": c["status"].lower(), "conclusion": c["conclusion"].lower(),
                     "started_at": c["startedAt"], "html_url": c["detailsUrl"]}
                    for c in checks if c["detailsUrl"].split("/runs/")[1].split("/")[0] == str(run_id)]})
            return json.dumps(data)

        with patch.object(pr_state, "gh", fake_gh):
            entry = pr_state.summarize(3122, ME)
        self.assertEqual(entry["ciFailing"], ["Check (macos-15)"])

    def test_entry_reports_snapshot_failure_and_ciRan_stays_false(self):
        data = {**pr([], self.SNAPSHOT), "body": ""}

        def fake_gh(*args, **_kwargs):
            # summarize loads auxChecks from the Actions API; serve the same UI snapshot run there.
            if args[0] == "api" and "/actions/runs?head_sha=" in args[1]:
                return json.dumps({"workflow_runs": [
                    {"id": 51, "name": "UI snapshot", "status": "completed", "conclusion": "failure",
                     "created_at": "2026-11-29T12:00:00Z"}]})
            if args[0] == "api" and args[1].endswith("/jobs?per_page=100"):
                return json.dumps({"jobs": [
                    {"name": c["name"], "status": c["status"].lower(), "conclusion": c["conclusion"].lower(),
                     "started_at": c["startedAt"],
                     "html_url": "https://github.com/fritzprix/libr-agent/actions/runs/51/job/1"}
                    for c in self.SNAPSHOT]})
            return json.dumps(data)

        with patch.object(pr_state, "gh", fake_gh):
            entry = pr_state.summarize(3122, ME)
        self.assertEqual((entry["ciRan"], entry["ciFailing"]), (False, ["Snapshot (macos-15)"]))

    def test_passed_aux_without_main_ci_does_not_run_ci(self):
        # An auxiliary workflow alone can never let the gatekeeper approve.
        passed = [dict(self.SNAPSHOT[0])]
        clean = [verdict(CLEAN_AT, "clean")]
        self.assertEqual(decide(pr(clean, passed)), "wait-ci")
        data = {**pr(clean, passed), "body": ""}
        with patch.object(pr_state, "gh", lambda *a, **k: json.dumps(data)):
            entry = pr_state.summarize(3122, ME)
        self.assertFalse(entry["ciRan"])


class NoUpdateTest(unittest.TestCase):
    """Without an update, the last verdict says who acts."""

    def test_after_each_verdict(self):
        at = "2026-11-29T13:00:00Z"
        expected = {"changes-requested": "address-gatekeeper", "clean": "wait-ci",
                    "approve": "wait-human", "escalate": "wait-owner"}
        for kind, action in expected.items():
            with self.subTest(kind=kind):
                self.assertEqual(decide(pr([verdict(at, kind)], rollup(3133))), action)

    def test_escalate_then_owner_comment_is_review(self):
        comments = [verdict("2026-11-29T10:00:00Z", "escalate"), plain("2026-11-29T11:00:00Z")]
        self.assertEqual(decide(pr(comments)), "review")


class WaitTest(unittest.TestCase):
    def test_running_ci_waits_for_both_loops(self):
        for number in (3129, 3130):
            with self.subTest(pr=number):
                self.assertEqual(decide(pr([plain("2026-11-29T14:00:00Z")], rollup(number))), "wait-ci")

    def test_blocker_conflict_and_needs_owner(self):
        self.assertEqual(decide(pr(), blockers=[3124]), "blocked")
        self.assertEqual(decide(pr(mergeable="CONFLICTING")), "resolve-conflict")
        self.assertEqual(decide(pr(labels=["needs-owner"])), "wait-owner")

    def test_unknown_mergeable_requeries_once_for_conflict(self):
        # #3489: GraphQL UNKNOWN right after the base advances must not hide CONFLICTING.
        first = {**pr(mergeable="UNKNOWN"), "body": ""}
        second = {**pr(mergeable="CONFLICTING"), "body": ""}
        views = [first, second]
        sleeps: list[float] = []

        def fake_gh(*args, sleep=None):
            if args[:2] == ("pr", "view"):
                return json.dumps(views.pop(0))
            if args[:2] == ("api", "repos/{owner}/{repo}/actions/runs?head_sha=" + HEAD + "&per_page=100"):
                return json.dumps({"workflow_runs": []})
            raise AssertionError(args)

        with patch.object(pr_state, "gh", fake_gh):
            entry = pr_state.summarize(
                3122, ME, sleep=sleeps.append, unknown_delay=0.01
            )
        self.assertEqual(entry["action"], "resolve-conflict")
        self.assertEqual(sleeps, [0.01])
        self.assertEqual(views, [])


class EscalateTest(unittest.TestCase):
    def test_same_item_declined_twice(self):
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested"),
                    response("2026-11-29T10:10:00Z", 1, "- **G1.1** declined — out of scope"),
                    verdict("2026-11-29T10:20:00Z", "changes-requested", rnd=2),
                    response("2026-11-29T10:30:00Z", 2, "- **G1.1** declined — still out of scope")]
        self.assertEqual(decide(pr(comments, labels=["worker:done"])), "escalate")

    def test_same_item_declined_twice_without_worker_done(self):
        # #3540: a decline-only response at the verdict head reaches the
        # escalate check too; the label is not required.
        comments = [verdict("2026-11-29T10:00:00Z", "changes-requested"),
                    response("2026-11-29T10:10:00Z", 1, "- **G1.1** declined — out of scope"),
                    verdict("2026-11-29T10:20:00Z", "changes-requested", rnd=2),
                    response("2026-11-29T10:30:00Z", 2, "- **G1.1** declined — still out of scope")]
        self.assertEqual(decide(pr(comments, rollup(3133))), "escalate")

    def test_declines_before_the_last_escalate_do_not_count(self):
        comments = [response("2026-11-29T09:00:00Z", 1, "- **G1.1** declined — a"),
                    verdict("2026-11-29T09:30:00Z", "escalate"),
                    verdict("2026-11-29T10:00:00Z", "changes-requested", rnd=1),
                    response("2026-11-29T10:10:00Z", 1, "- **G1.1** declined — b")]
        self.assertEqual(decide(pr(comments, labels=["worker:done"])), "review")


class ExclusiveTest(unittest.TestCase):
    def test_action_sets_do_not_overlap(self):
        self.assertFalse(pr_state.GATEKEEPER_ACTIONS & pr_state.WORKER_ACTIONS)


class QueueTest(unittest.TestCase):
    def fake_gh(self, prs):
        def run(*args, sleep=None):
            if args[:2] == ("api", "user"):
                return ME
            if args[:2] == ("pr", "list"):
                return json.dumps([{"number": n, "isDraft": False} for n in prs])
            if args[:2] == ("pr", "view"):
                value = prs[int(args[2])]
                if isinstance(value, Exception):
                    raise value
                return json.dumps(value)
            if args[0] == "api" and "/actions/runs?head_sha=" in args[1]:
                return json.dumps({"workflow_runs": []})
            raise AssertionError(args)
        return run

    def test_one_failed_lookup_skips_only_that_pr(self):
        good = copy.deepcopy(pr([verdict(CLEAN_AT, "clean")], rollup(3122)))
        good["number"] = 2
        good["body"] = ""
        with patch.object(pr_state, "gh", self.fake_gh({1: pr_state.GhError("HTTP 504"), 2: good})):
            entries = pr_state.queue()
        self.assertEqual([(e["number"], e["action"]) for e in entries], [(1, "error"), (2, "review")])
        self.assertTrue(entries[1]["ciRan"])
        self.assertEqual(entries[1]["ciFailing"], [])

    def test_entry_fields(self):
        data = pr([verdict("2026-11-29T10:00:00Z", "changes-requested", OLD),
                   verdict("2026-11-29T11:00:00Z", "escalate", OLD, 2)])
        data["body"] = ""
        with patch.object(pr_state, "gh", self.fake_gh({3122: data})):
            entry = pr_state.queue()[0]
        self.assertEqual((entry["round"], entry["reviewedHead"], entry["ciRan"]), (1, OLD, False))

    def test_gh_retries_then_raises(self):
        fail = type("R", (), {"returncode": 1, "stdout": "", "stderr": "HTTP 504"})()
        ok = type("R", (), {"returncode": 0, "stdout": "ok", "stderr": ""})()
        results = [fail, ok]
        with patch.object(pr_state.subprocess, "run", side_effect=lambda *a, **k: results.pop(0)):
            self.assertEqual(pr_state.gh("pr", "list", sleep=lambda s: None), "ok")
        results = [fail, fail, fail]
        with patch.object(pr_state.subprocess, "run", side_effect=lambda *a, **k: results.pop(0)):
            with self.assertRaises(pr_state.GhError):
                pr_state.gh("pr", "list", sleep=lambda s: None)


if __name__ == "__main__":
    unittest.main()


class WaitWorkerTest(unittest.TestCase):
    """A fresh head without worker:done waits 30 minutes before the gatekeeper reviews it."""

    NOW = pr_state.datetime.fromisoformat("2026-12-28T10:20:00+00:00")

    def with_commit(self, data, at):
        return {**data, "commits": [{"oid": HEAD, "committedDate": at}]}

    def decide_at(self, data):
        return pr_state.decide(data, ME, [], now=self.NOW)[0]

    def test_new_pr_without_worker_done_waits_then_reviews(self):
        self.assertEqual(self.decide_at(self.with_commit(pr([]), "2026-12-28T10:00:00Z")), "wait-worker")
        self.assertEqual(self.decide_at(self.with_commit(pr([]), "2026-12-28T09:40:00Z")), "review")

    def test_new_pr_with_worker_done_reviews_at_once(self):
        data = self.with_commit(pr([], labels=["worker:done"]), "2026-12-28T10:00:00Z")
        self.assertEqual(self.decide_at(data), "review")

    def test_new_head_after_clean_waits_without_worker_done(self):
        clean = [verdict(CLEAN_AT, "clean", head=OLD)]
        self.assertEqual(self.decide_at(self.with_commit(pr(clean), "2026-12-28T10:00:00Z")), "wait-worker")

    def test_owner_comment_after_verdict_reviews_during_grace(self):
        comments = [verdict(CLEAN_AT, "clean", head=OLD), plain("2026-12-28T10:05:00Z")]
        self.assertEqual(self.decide_at(self.with_commit(pr(comments), "2026-12-28T10:00:00Z")), "review")

    def test_missing_commit_date_reviews(self):
        self.assertEqual(self.decide_at(pr([])), "review")
