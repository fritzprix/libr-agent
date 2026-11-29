#!/usr/bin/env python3
"""Tests for tick_gate logic."""
import io
import json
import os
import subprocess
import tempfile
import time
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

import issue_candidates
import tick_gate
import worker_slots


def approvals_issue(number, labels=(), assignees=()):
    return {
        "number": number,
        "labels": [{"name": name} for name in labels],
        "assignees": [{"login": login} for login in assignees],
    }


class TickGateTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.tmp_dir = Path(self._tmp.name)
        self.state_file = self.tmp_dir / "state.json"
        self.lock_file = self.tmp_dir / "tick.lock"
        self._loop_env = patch.dict(
            os.environ,
            {"LOOP_STATE_DIR": str(self.tmp_dir), tick_gate.skills_freshness.SKIP_GATE_ENV: "1"},
        )
        self._loop_env.start()
        self.addCleanup(self._loop_env.stop)
        for name in ("WORKER_ID", "WORKER_LOOP_SESSION_ID", "CLAUDE_CODE_SESSION_ID", "WORKER_LOOP_HOLDER_PID",
                     "WORKER_LOOP_TOKEN", "WORKER_LOOP_INHERITED_TOKEN"):
            os.environ.pop(name, None)
        no_processes = patch.object(tick_gate.worker_state, "_process_info_lookup", lambda pid: None)
        no_processes.start()
        self.addCleanup(no_processes.stop)
        # list_open_prs uses issue_candidates' own gh wrapper, which patching
        # tick_gate.gh does not cover. Unpatched, a test reads the real repo.
        no_open_prs = patch.object(issue_candidates, "list_open_prs", return_value=[])
        no_open_prs.start()
        self.addCleanup(no_open_prs.stop)
        no_items = patch.object(tick_gate.next_item, "next_item", return_value=None)
        no_items.start()
        self.addCleanup(no_items.stop)

    def _run(self, *args):
        """Run tick_gate.main; return (exit code, stdout)."""
        buffer = io.StringIO()
        with redirect_stdout(buffer), redirect_stderr(buffer), \
             patch("sys.argv", ["tick_gate.py", "--state-file", str(self.state_file), *args]), \
             self.assertRaises(SystemExit) as cm:
            tick_gate.main()
        return cm.exception.code, buffer.getvalue()

    def _lock(self):
        """--lock; return (exit code, token)."""
        code, out = self._run("--lock")
        token = next((line.split()[1] for line in out.splitlines() if line.startswith("TOKEN ")), None)
        return code, token

    def test_load_and_save_state(self):
        state = {"current": None, "lastLockHash": "abc"}
        tick_gate.save_state(self.state_file, state)
        loaded = tick_gate.load_state(self.state_file)
        self.assertEqual(loaded, state)

    def test_corrupt_state_json_is_never_overwritten_by_lock(self):
        # #2613 owner note: a corrupt existing state.json must make --lock fail
        # hard, byte-identical, instead of silently rewriting it as {}.
        corrupt = '{"current": "pr:1", broken'
        self.state_file.write_text(corrupt, encoding="utf-8")
        buffer = io.StringIO()
        with redirect_stderr(buffer), \
             patch("sys.argv", ["tick_gate.py", "--state-file", str(self.state_file), "--lock"]), \
             self.assertRaises(SystemExit) as cm:
            tick_gate.main()
        self.assertEqual(cm.exception.code, tick_gate.EXIT_ERROR)
        self.assertIn("state file error", buffer.getvalue())
        self.assertEqual(self.state_file.read_bytes(), corrupt.encode("utf-8"))
        self.assertFalse(self.lock_file.is_file())

    def test_lock_acquire_and_release(self):
        self.assertFalse(tick_gate.check_lock(self.lock_file))
        tick_gate.acquire_lock(self.lock_file)
        self.assertTrue(tick_gate.check_lock(self.lock_file))
        tick_gate.release_lock(self.lock_file)
        self.assertFalse(tick_gate.check_lock(self.lock_file))

    def test_lock_with_pid(self):
        # Current process PID is alive
        tick_gate.acquire_lock(self.lock_file, pid=os.getpid())
        self.assertTrue(tick_gate.check_lock(self.lock_file))

    def test_dead_pid_is_a_stale_lock(self):
        tick_gate.acquire_lock(self.lock_file, pid=9999999)
        self.assertFalse(tick_gate.check_lock(self.lock_file))

    def test_stale_lock_by_ttl(self):
        self.assertEqual(tick_gate.LOCK_TTL_SECONDS, 1800)
        # Create a lock file with timestamp older than TTL
        old_time = time.time() - (tick_gate.LOCK_TTL_SECONDS + 10)
        self.lock_file.write_text(json.dumps({"time": old_time, "pid": os.getpid()}))
        self.assertFalse(tick_gate.check_lock(self.lock_file))

    def _gate_with(self, item):
        return patch.object(tick_gate.next_item, "next_item", return_value=item)

    def test_noop_only_when_there_is_no_next_item(self):
        with self._gate_with(None):
            code, out = self._run("--lock")
        self.assertEqual(code, tick_gate.EXIT_NOOP)
        self.assertIn("NOOP", out)
        self.assertEqual(worker_slots.load_slots(), {})

    def test_actionable_pr_runs_every_time(self):
        # #3123: no idle memo. The same actionable PR wakes every tick.
        item = {"kind": "pr", "number": 7, "action": "fix-ci", "url": "u"}
        with self._gate_with(item):
            for _ in range(2):
                code, token = self._lock()
                self.assertEqual(code, tick_gate.EXIT_RUN)
                self.assertEqual(self._run("--token", token, "--update", "--unlock")[0], tick_gate.EXIT_RUN)

    def test_free_issue_runs_after_an_idle_tick(self):
        with self._gate_with({"kind": "issue", "number": 12, "ownerAnswer": None, "url": "u"}):
            code, token = self._lock()
            self.assertEqual(code, tick_gate.EXIT_RUN)
            self._run("--token", token, "--update", "--unlock")
            code, out = self._run("--lock")
        self.assertEqual(code, tick_gate.EXIT_RUN)
        self.assertIn("issue #12", out)

    def test_current_work_runs_without_looking_for_items(self):
        with self._gate_with(None) as found:
            tick_gate.save_state(self.state_file, {"current": {"ref": "issue:3", "branch": "b"}})
            code, _ = self._run("--lock")
        self.assertEqual(code, tick_gate.EXIT_RUN)
        found.assert_not_called()

    def test_github_error_is_not_noop(self):
        with patch.object(tick_gate.next_item, "next_item", side_effect=tick_gate.GhError("boom")):
            code, _ = self._run("--lock")
        self.assertEqual(code, tick_gate.EXIT_ERROR)
        self.assertEqual(worker_slots.load_slots(), {})

    def _hold_with_state(self, state):
        """Take the lease, then set state as the tick would."""
        with self._gate_with({"kind": "issue", "number": 1, "url": "u"}):
            _, token = self._lock()
        tick_gate.save_state(self.state_file, state)
        return token

    def test_unlock_releases_the_lock_and_ignores_update(self):
        token = self._hold_with_state({"current": None})
        self.assertTrue(tick_gate.check_lock(self.lock_file))
        self.assertEqual(self._run("--token", token, "--update", "--unlock")[0], tick_gate.EXIT_RUN)
        self.assertFalse(tick_gate.check_lock(self.lock_file))
        self.assertEqual(tick_gate.load_state(self.state_file), {"current": None})

    def test_unlock_error_still_releases_the_lock(self):
        token = self._hold_with_state({})
        with patch.object(tick_gate, "load_state", side_effect=tick_gate.GhError("simulated gh failure")):
            code, _ = self._run("--token", token, "--unlock")
        self.assertEqual(code, tick_gate.EXIT_ERROR)
        self.assertFalse(tick_gate.check_lock(self.lock_file))

    # --- skills-freshness gate (setUp skips it; these tests re-enable it) ---

    def _no_freshness_skip(self):
        # patch.dict in setUp restores the original env on cleanup, so popping
        # here only affects this test.
        os.environ.pop(tick_gate.skills_freshness.SKIP_GATE_ENV, None)

    def test_lock_exits_skills_stale_without_taking_a_slot(self):
        # G1.1: stale skills exit 5 before a slot or lease is taken.
        self._no_freshness_skip()
        stale = (False, "skills under .agents/skills differ from origin/dev/0.9.x")
        with patch.object(tick_gate.skills_freshness, "resolve_base_branch", return_value="dev/0.9.x"), \
             patch.object(tick_gate.skills_freshness, "check_skills_fresh", return_value=stale), \
             patch.object(tick_gate.skills_freshness, "fast_forward_main", return_value=(False, "dirty")):
            code, out = self._run("--lock")
        self.assertEqual(code, tick_gate.skills_freshness.GATE_STALE_EXIT)
        self.assertIn("differ", out)
        self.assertNotIn("TOKEN", out)
        self.assertEqual(worker_slots.load_slots(), {})

    def test_lock_errors_when_dev_base_unresolvable(self):
        # G1.2: an unresolvable dev base is EXIT_ERROR, never a stale verdict.
        self._no_freshness_skip()
        error = tick_gate.skills_freshness.SkillsFreshnessError("could not resolve the dev base branch")
        with patch.object(tick_gate.skills_freshness, "resolve_base_branch", side_effect=error):
            code, out = self._run("--lock")
        self.assertEqual(code, tick_gate.EXIT_ERROR)
        self.assertIn("dev base", out)
        self.assertNotIn("TOKEN", out)
        self.assertEqual(worker_slots.load_slots(), {})

    def test_lock_errors_when_git_fetch_fails(self):
        # G1.3: a fetch failure inside the check is EXIT_ERROR, not stale (5).
        self._no_freshness_skip()
        error = tick_gate.skills_freshness.SkillsFreshnessError("git fetch origin dev/0.9.x failed")
        with patch.object(tick_gate.skills_freshness, "resolve_base_branch", return_value="dev/0.9.x"), \
             patch.object(tick_gate.skills_freshness, "check_skills_fresh", side_effect=error):
            code, out = self._run("--lock")
        self.assertEqual(code, tick_gate.EXIT_ERROR)
        self.assertIn("git fetch", out)
        self.assertNotIn("TOKEN", out)
        self.assertEqual(worker_slots.load_slots(), {})

    def test_lock_errors_when_repo_root_fails(self):
        # G1.3: CalledProcessError from _repo_root must be a clean EXIT_ERROR.
        self._no_freshness_skip()
        root_error = subprocess.CalledProcessError(128, ["git", "rev-parse", "--show-toplevel"])
        with patch.object(tick_gate.skills_freshness, "_repo_root", side_effect=root_error):
            code, out = self._run("--lock")
        self.assertEqual(code, tick_gate.EXIT_ERROR)
        self.assertIn("skills freshness check error", out)
        self.assertNotIn("TOKEN", out)
        self.assertEqual(worker_slots.load_slots(), {})


class PendingApprovedIssueTest(unittest.TestCase):
    def pending(self, issues, prs=(), claims=None, worker="worker", comments=(), blocked_by=None, sub_issues=None):
        def _gh(*args):
            if args[:2] == ("api", "user"):
                return "me\n"
            if args[:3] == ("issue", "list", "--state"):
                self.assertIn("--label", args)
                self.assertEqual(args[args.index("--label") + 1], "approved")
                return json.dumps(list(issues))
            if args[:2] == ("issue", "view"):
                return json.dumps({"comments": list(comments)})
            if args[0] == "api" and args[1].endswith("/sub_issues"):
                number = int(args[1].split("/issues/", 1)[1].split("/", 1)[0])
                return json.dumps((sub_issues or {}).get(number, []))
            if args[0] == "api" and args[1].endswith("/dependencies/blocked_by"):
                number = int(args[1].split("/issues/", 1)[1].split("/", 1)[0])
                return json.dumps((blocked_by or {}).get(number, []))
            raise ValueError(f"Unexpected gh call: {args}")

        with patch.object(issue_candidates, "gh", side_effect=_gh), \
             patch.object(issue_candidates, "list_open_prs", return_value=list(prs)), \
             patch.object(issue_candidates.worker_claims, "load_claims", return_value=claims or {}):
            candidates, _ = issue_candidates.list_candidates(worker)
            return candidates[0]["number"] if candidates else None

    def test_returns_none_without_an_approved_issue(self):
        self.assertIsNone(self.pending([approvals_issue(1, ["bug"]), approvals_issue(2, ["auto:producer", "validated"])]))

    def test_returns_the_lowest_approved_issue_number(self):
        self.assertEqual(self.pending([approvals_issue(9, ["approved"]), approvals_issue(3, ["approved"])]), 3)

    def test_issue_covered_by_an_open_pr_is_skipped(self):
        prs = [{"number": 7, "title": "Fixes #3", "body": "", "headRefName": "fix/slug-3"}]
        self.assertEqual(self.pending([approvals_issue(3, ["approved"]), approvals_issue(5, ["approved"])], prs=prs), 5)

    def test_issue_claimed_by_another_worker_is_skipped(self):
        claims = {"issue:3": {"worker": "worker-2", "at": 0}}
        self.assertEqual(
            self.pending([approvals_issue(3, ["approved"]), approvals_issue(5, ["approved"])], claims=claims), 5
        )

    def test_issue_assigned_to_someone_else_is_skipped(self):
        self.assertIsNone(self.pending([approvals_issue(3, ["approved"], ["other"])]))

    def test_epic_and_auto_e2e_are_not_pending(self):
        issues = [
            approvals_issue(3, ["approved", "epic"]),
            approvals_issue(5, ["approved", "auto:e2e"]),
            approvals_issue(7, ["approved"]),
        ]
        self.assertEqual(self.pending(issues), 7)
        self.assertIsNone(self.pending(issues[:2]))

    def test_issue_waiting_on_the_owner_is_not_pending(self):
        question = {"author": {"login": "me"}, "body": "<!-- worker-loop: needs-owner -->\n(a) or (b)?",
                    "createdAt": "2026-01-01T00:00:00Z"}
        issue = approvals_issue(3, ["approved", "needs-owner"])
        self.assertIsNone(self.pending([issue], comments=[question]))
        answer = {"author": {"login": "me"}, "body": "(a)", "createdAt": "2026-01-02T00:00:00Z"}
        self.assertEqual(self.pending([issue], comments=[question, answer]), 3)

    def test_issue_with_an_open_blocker_is_not_pending(self):
        blocked = {**approvals_issue(3, ["approved"]), "body": "Depends on #2"}
        self.assertIsNone(self.pending([blocked], blocked_by={3: [{"number": 2, "state": "open"}]}))
        self.assertEqual(self.pending([blocked], blocked_by={3: [{"number": 2, "state": "closed"}]}), 3)
        self.assertEqual(self.pending([blocked]), 3)

    def test_parent_issue_without_epic_label_is_not_pending(self):
        parent = approvals_issue(3022, ["approved"])
        self.assertIsNone(self.pending([parent], sub_issues={3022: [3010, 3011]}))
        leaf = approvals_issue(3030, ["approved"])
        self.assertEqual(self.pending([parent, leaf], sub_issues={3022: [3010]}), 3030)


if __name__ == "__main__":
    unittest.main()
