#!/usr/bin/env python3
"""Tests for tick_gate logic."""
import io
import json
import os
import tempfile
import time
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

import issue_candidates
import lease_heartbeat
import tick_gate
import worker_slots
import worker_state
from worker_state import Owner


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
        self.slots = self.tmp_dir / "slots.json"
        self._loop_env = patch.dict(
            os.environ,
            {
                "LOOP_STATE_DIR": str(self.tmp_dir),
                tick_gate.loop_base.SKIP_SYNC_ENV: "1",
                # `--lock` starts a real heartbeat; keep leaked ones short.
                "WORKER_LOOP_HEARTBEAT_SECONDS": "0.2",
                "WORKER_LOOP_HEARTBEAT_MAX_SECONDS": "2",
            },
        )
        self._loop_env.start()
        self.addCleanup(self._loop_env.stop)
        self.addCleanup(self._release_all)
        for name in ("WORKER_ID", "WORKER_LOOP_SESSION_ID", "CLAUDE_CODE_SESSION_ID", "WORKER_LOOP_HOLDER_PID",
                     "WORKER_LOOP_TOKEN", "WORKER_LOOP_INHERITED_TOKEN"):
            os.environ.pop(name, None)
        no_processes = patch.object(tick_gate.worker_state, "_process_info_lookup", lambda pid: None)
        no_processes.start()
        self.addCleanup(no_processes.stop)
        # list_closing_prs uses issue_candidates' own gh wrapper, which patching
        # tick_gate.gh does not cover. Unpatched, a test reads the real repo.
        no_prs = patch.object(issue_candidates, "list_closing_prs", return_value=[])
        no_prs.start()
        self.addCleanup(no_prs.stop)
        no_items = patch.object(tick_gate.next_item, "next_item", return_value=None)
        no_items.start()
        self.addCleanup(no_items.stop)

    def _release_all(self):
        try:
            workers = list(worker_slots.load_records())
        except worker_state.StateFileCorrupt:
            return  # the corrupt-file test leaves the record file broken on purpose
        for worker in workers:
            lease_heartbeat.stop(worker)
            worker_slots.force_release_lease(worker)

    def _run(self, *args):
        """Run tick_gate.main; return (exit code, stdout)."""
        buffer = io.StringIO()
        with redirect_stdout(buffer), redirect_stderr(buffer), \
             patch("sys.argv", ["tick_gate.py", *args]), \
             self.assertRaises(SystemExit) as cm:
            tick_gate.main()
        return cm.exception.code, buffer.getvalue()

    def _lock(self, *args):
        """--lock; return (exit code, worker, token)."""
        code, out = self._run("--lock", *args)
        token = next((line.split()[1] for line in out.splitlines() if line.startswith("TOKEN ")), None)
        worker = next((line.split()[1] for line in out.splitlines() if line.startswith("WORKER ")), None)
        return code, worker, token

    def test_corrupt_slots_json_is_never_overwritten_by_lock(self):
        # #2613 owner note: a corrupt existing record file must make --lock fail
        # hard, byte-identical, instead of silently rewriting it as {}.
        corrupt = '{"worker": {"token": "abc", broken'
        self.slots.write_text(corrupt, encoding="utf-8")
        buffer = io.StringIO()
        with redirect_stderr(buffer), \
             patch("sys.argv", ["tick_gate.py", "--lock"]), \
             self.assertRaises(SystemExit) as cm:
            tick_gate.main()
        self.assertEqual(cm.exception.code, tick_gate.EXIT_ERROR)
        self.assertIn("state file error", buffer.getvalue())
        self.assertEqual(self.slots.read_bytes(), corrupt.encode("utf-8"))

    def test_lease_acquire_and_release(self):
        # One record (#3135): acquiring writes the lease fields, and only the
        # token that acquired them may clear them.
        worker = worker_slots.acquire_slot(Owner("session:a", "session", os.getpid(), None, True), "t1")
        self.assertTrue(worker_slots.is_live(worker))
        self.assertFalse(worker_slots.release_lease(worker, "other"))
        self.assertTrue(worker_slots.is_live(worker))
        self.assertTrue(worker_slots.release_lease(worker, "t1"))
        self.assertEqual(worker_slots.load_records(), {})

    def test_lease_with_a_dead_pid_is_not_live(self):
        worker = worker_slots.acquire_slot(Owner("session:dead", "session", 9999999, None, True), "t1")
        self.assertFalse(worker_slots.is_live(worker))

    def test_lease_expires_after_ttl(self):
        self.assertEqual(worker_state.LEASE_TTL_SECONDS, 1800)
        worker = worker_slots.acquire_slot(Owner("anon:a", "anon"), "t1")
        records = worker_slots.load_records()
        records[worker]["renewedAt"] = time.time() - worker_state.LEASE_TTL_SECONDS - 10
        worker_state.atomic_write_json(self.slots, records)
        self.assertTrue(worker_state.lease_expired(records[worker]))
        self.assertFalse(worker_slots.is_live(worker))

    def _gate_with(self, item):
        return patch.object(tick_gate.next_item, "next_item", return_value=item)

    def test_noop_only_when_there_is_no_next_item(self):
        with self._gate_with(None):
            code, out = self._run("--lock")
        self.assertEqual(code, tick_gate.EXIT_NOOP)
        self.assertIn("NOOP", out)
        self.assertEqual(worker_slots.load_records(), {})

    def test_actionable_pr_runs_every_time(self):
        # #3123: no idle memo. The same actionable PR wakes every tick.
        item = {"kind": "pr", "number": 7, "action": "fix-ci", "url": "u"}
        with self._gate_with(item):
            for _ in range(2):
                code, worker, token = self._lock()
                self.assertEqual(code, tick_gate.EXIT_RUN)
                self.assertEqual(
                    self._run("--worker", worker, "--token", token, "--update", "--unlock")[0],
                    tick_gate.EXIT_RUN,
                )

    def test_auxiliary_fix_ci_and_resolve_conflict_wake_the_gate(self):
        # #3489: tick_gate RUN for aux CI failures (fix-ci) and merge conflicts.
        for action in ("fix-ci", "resolve-conflict"):
            with self.subTest(action=action):
                item = {"kind": "pr", "number": 7, "action": action, "url": "u"}
                with self._gate_with(item):
                    code, worker, token = self._lock()
                    self.assertEqual(code, tick_gate.EXIT_RUN)
                    self.assertEqual(
                        self._run(
                            "--worker", worker, "--token", token, "--update", "--unlock"
                        )[0],
                        tick_gate.EXIT_RUN,
                    )

    def test_free_issue_runs_after_an_idle_tick(self):
        with self._gate_with({"kind": "issue", "number": 12, "ownerAnswer": None, "url": "u"}):
            code, worker, token = self._lock()
            self.assertEqual(code, tick_gate.EXIT_RUN)
            self.assertEqual(self._run("--worker", worker, "--token", token, "--update", "--unlock")[0], tick_gate.EXIT_RUN)
            code, out = self._run("--lock")
        self.assertEqual(code, tick_gate.EXIT_RUN)
        self.assertIn("issue #12", out)

    def test_current_work_runs_without_looking_for_items(self):
        # A crash-resumed slot carries `current` in its record (#3135): a tick
        # that inherits it runs without asking what is next.
        worker_slots.set_current("worker", {"ref": "issue:3", "branch": "b"})
        with self._gate_with(None) as found:
            code, worker, _ = self._lock()
        self.assertEqual(code, tick_gate.EXIT_RUN)
        self.assertEqual(worker, "worker")
        found.assert_not_called()

    def test_orphaned_work_gates_run_with_orphaned_lines(self):
        # A dead slot that left `current` work: a tick pinned elsewhere sees it
        # as `ORPHANED <slot> <ref>` and `worker_worktree.py takeover` resumes it.
        worker_state.atomic_write_json(self.slots, {"worker-2": {
            "token": "dead-token", "renewedAt": time.time() - 7300,
            "current": {"ref": "issue:9", "branch": "fix/9"},
        }})
        with self._gate_with(None):
            code, out = self._run("--lock", "--worker", "worker-3")
        self.assertEqual(code, tick_gate.EXIT_RUN)
        self.assertIn("ORPHANED worker-2 issue:9 branch=fix/9", out)

    def test_github_error_is_not_noop(self):
        with patch.object(tick_gate.next_item, "next_item", side_effect=tick_gate.GhError("boom")):
            code, _ = self._run("--lock")
        self.assertEqual(code, tick_gate.EXIT_ERROR)
        self.assertEqual(worker_slots.load_records(), {})

    def _hold(self):
        """Take a lease as a running tick would; return (worker, token)."""
        with self._gate_with({"kind": "issue", "number": 1, "url": "u"}):
            _, worker, token = self._lock()
        return worker, token

    def test_unlock_releases_the_lease_and_ignores_update(self):
        worker, token = self._hold()
        self.assertTrue(worker_slots.is_live(worker))
        self.assertEqual(self._run("--worker", worker, "--token", token, "--update", "--unlock")[0], tick_gate.EXIT_RUN)
        self.assertFalse(worker_slots.is_live(worker))

    def test_unlock_error_still_releases_the_lease(self):
        worker, token = self._hold()
        with patch.object(tick_gate.worker_claims, "release_finished",
                          side_effect=tick_gate.GhError("simulated gh failure")):
            code, _ = self._run("--worker", worker, "--token", token, "--unlock")
        self.assertEqual(code, tick_gate.EXIT_ERROR)
        self.assertFalse(worker_slots.is_live(worker))

    def test_a_stale_token_unlocks_nothing(self):
        worker, _ = self._hold()
        code, out = self._run("--worker", worker, "--token", "a-token-from-an-older-run", "--unlock")
        self.assertEqual(code, tick_gate.EXIT_LEASE_LOST)
        self.assertIn("LEASE LOST", out)
        self.assertTrue(worker_slots.is_live(worker))

    # --- base sync gate (setUp skips it; these tests re-enable it) ---

    def test_lock_passes_allow_dirty_checkout_to_base_sync(self):
        os.environ.pop(tick_gate.loop_base.SKIP_SYNC_ENV, None)
        with patch.object(tick_gate.loop_base, "sync", return_value="BASE dev/0.9.x abc1234") as mock_sync:
            code, _ = self._run("--lock")
        self.assertEqual(code, tick_gate.EXIT_NOOP)
        mock_sync.assert_called_once_with(allow_dirty_checkout=True)

    def test_lock_stops_without_a_slot_when_base_sync_stops(self):
        os.environ.pop(tick_gate.loop_base.SKIP_SYNC_ENV, None)
        stopped = tick_gate.loop_base.SyncStopped("dev/0.9.x cannot fast-forward to origin/dev/0.9.x")
        with patch.object(tick_gate.loop_base, "sync", side_effect=stopped):
            code, out = self._run("--lock")
        self.assertEqual(code, tick_gate.loop_base.EXIT_SYNC_STOPPED)
        self.assertIn("cannot fast-forward", out)
        self.assertNotIn("TOKEN", out)
        self.assertEqual(worker_slots.load_records(), {})

    def test_lock_errors_without_a_slot_when_the_base_cannot_be_read(self):
        os.environ.pop(tick_gate.loop_base.SKIP_SYNC_ENV, None)
        error = tick_gate.loop_base.BaseError("the main checkout is on a detached HEAD")
        with patch.object(tick_gate.loop_base, "sync", side_effect=error):
            code, out = self._run("--lock")
        self.assertEqual(code, tick_gate.EXIT_ERROR)
        self.assertIn("detached HEAD", out)
        self.assertNotIn("TOKEN", out)
        self.assertEqual(worker_slots.load_records(), {})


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
             patch.object(issue_candidates, "list_closing_prs", return_value=list(prs)), \
             patch.object(issue_candidates.worker_claims, "load_claims", return_value=claims or {}):
            candidates, _ = issue_candidates.list_candidates(worker)
            return candidates[0]["number"] if candidates else None

    def test_returns_none_without_an_approved_issue(self):
        self.assertIsNone(self.pending([approvals_issue(1, ["bug"]), approvals_issue(2, ["auto:producer", "validated"])]))

    def test_returns_the_lowest_approved_issue_number(self):
        self.assertEqual(self.pending([approvals_issue(9, ["approved"]), approvals_issue(3, ["approved"])]), 3)

    def test_issue_covered_by_an_open_pr_is_skipped(self):
        prs = [{"number": 7, "title": "Fixes #3", "body": "", "headRefName": "fix/slug-3", "state": "OPEN"}]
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
