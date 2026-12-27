#!/usr/bin/env python3
"""Concurrency tests: claims, `current` work, status, and slot worktrees (reset, switch, takeover).

Claims and `current` live in the slot record (#3135); these scenarios read and
write them through `worker_slots`/`worker_claims` exactly as a tick does.

Shared setup: concurrency_case.py.
"""
import json
import os
import subprocess
import sys
import time
import unittest
from unittest.mock import patch

import lease
import lease_heartbeat
import worker_claims
import worker_slots
import worker_state
import worker_worktree
from concurrency_case import (
    SCRIPTS,
    StateDirCase,
    anon,
    live_session,
)


def _aged_record(token="deadbeef", age=9 * 24 * 3600):
    now = int(time.time()) - age
    return {"token": token, "startedAt": now, "renewedAt": now}


class ClaimRecoveryTest(StateDirCase):
    def test_malformed_claims_do_not_stop_a_tick(self):
        worker_state.atomic_write_json(worker_slots.slots_path(), {"worker-9": {
            **_aged_record(),
            "claims": {"issue:1": {"at": 1}, "issue:2": "not-an-object", "issue:3": None},
        }})
        held = lease.acquire(anon())
        self.assertTrue(lease.is_held_by(held.worker, held.token))
        self.assertEqual(worker_claims.load_claims(), {})

    def test_unlock_releases_claims_except_current(self):
        held = lease.acquire(anon())
        worker_claims.claim(held.worker, "pr:1", token=held.token)
        worker_claims.claim(held.worker, "issue:2", token=held.token)
        self.set_state(held.worker, {"current": {"ref": "issue:2", "branch": "fix/x-2"}})
        code, _ = self.gate("--worker", held.worker, "--token", held.token, "--unlock")
        self.assertEqual(code, 0)
        self.assertEqual(set(worker_claims.load_claims()), {"issue:2"})

    def test_pr_conversion_frees_the_issue(self):
        held = lease.acquire(anon())
        worker_claims.claim(held.worker, "issue:2", token=held.token)
        self.set_state(held.worker, {"current": None})  # the PR is open; current was cleared
        self.gate("--worker", held.worker, "--token", held.token, "--unlock")
        self.assertEqual(worker_claims.load_claims(), {})

    def test_crashed_workers_claim_is_recovered_at_the_next_tick(self):
        crashed = lease.acquire(anon("crashed"), requested="worker-2")
        worker_claims.claim(crashed.worker, "pr:9", token=crashed.token)
        self.age(crashed.worker, worker_state.LEASE_TTL_SECONDS + 60)
        lease.acquire(anon("solo"))
        self.assertEqual(worker_claims.load_claims(), {})

    def test_live_workers_claim_is_never_taken(self):
        running = lease.acquire(live_session("running"), requested="worker-2")
        worker_claims.claim(running.worker, "pr:9", token=running.token)
        self.age(running.worker, 7 * 24 * 3600)
        other = lease.acquire(anon("other"))
        self.assertEqual(worker_claims.claim(other.worker, "pr:9", token=other.token), "worker-2")

    def test_abandoned_current_keeps_its_claim_and_is_resumed_first(self):
        self.set_state("worker-3", {
            "current": {"ref": "issue:4", "branch": "fix/x-4"},
            "claims": {"issue:4": {"at": 1}, "pr:5": {"at": 1}},  # current does not need pr:5
        })
        held = lease.acquire(anon("solo"))
        self.assertEqual(held.worker, "worker-3")
        # The slot's new owner holds both until its tick ends; then only `current` stays.
        code, _ = self.gate("--worker", held.worker, "--token", held.token, "--unlock")
        self.assertEqual(code, 0)
        self.assertEqual(set(worker_claims.load_claims()), {"issue:4"})

    def test_current_that_names_no_ref_keeps_the_claim(self):
        # The unreadable-state guarantee in record form: what cannot be matched
        # is kept rather than guessed.
        self.set_state("worker-2", {
            "current": {"note": "left by an older version"}, "claims": {"issue:4": {"at": 1}},
        })
        lease.acquire(anon("solo"))
        self.assertIn("issue:4", worker_claims.load_claims())


class CurrentCliTest(StateDirCase):
    def cli(self, *args):
        """worker_state.py as a real process; return (exit code, output)."""
        result = subprocess.run(
            [sys.executable, str(SCRIPTS / "worker_state.py"), *args],
            capture_output=True, text=True, env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"},
        )
        return result.returncode, result.stdout + result.stderr

    def current(self, worker):
        return worker_slots.get_current(worker)

    def test_set_and_clear_round_trip_reflected_in_status(self):
        held = lease.acquire(anon())
        auth = ("--worker", held.worker, "--token", held.token)
        code, _ = self.cli("set-current", *auth, "--ref", "issue:7", "--branch", "feat/x-7")
        self.assertEqual(code, 0)
        expected = {"ref": "issue:7", "branch": "feat/x-7"}
        self.assertEqual(self.current(held.worker), expected)
        self.assertEqual(worker_state.status()["workers"][held.worker]["current"], expected)
        code, _ = self.cli("clear-current", *auth)
        self.assertEqual(code, 0)
        self.assertIsNone(self.current(held.worker))
        self.assertIsNone(worker_state.status()["workers"][held.worker]["current"])

    def test_set_current_keeps_the_rest_of_the_record(self):
        held = lease.acquire(anon())
        worker_claims.claim(held.worker, "issue:6", token=held.token)
        self.cli("set-current", "--worker", held.worker, "--token", held.token, "--ref", "issue:7")
        record = worker_slots.load_records()[held.worker]
        self.assertIn("issue:6", record["claims"])
        self.assertEqual(record["current"], {"ref": "issue:7", "branch": None})

    def test_lease_lost_blocks_set_and_clear(self):
        held = lease.acquire(anon())
        self.set_state(held.worker, {"current": {"ref": "issue:7", "branch": "b"}})
        bad = ("--worker", held.worker, "--token", "not-the-token")
        code, out = self.cli("clear-current", *bad)
        self.assertEqual(code, worker_state.EXIT_LEASE_LOST)
        self.assertIn("LEASE LOST", out)
        code, _ = self.cli("set-current", *bad, "--ref", "issue:8")
        self.assertEqual(code, worker_state.EXIT_LEASE_LOST)
        self.assertEqual(self.current(held.worker), {"ref": "issue:7", "branch": "b"})

    def test_set_current_rejects_bad_ref(self):
        held = lease.acquire(anon())
        for ref in (None, "7", "branch:x"):
            extra = ("--ref", ref) if ref else ()
            code, _ = self.cli("set-current", "--worker", held.worker, "--token", held.token, *extra)
            self.assertEqual(code, 2)
        self.assertIsNone(self.current(held.worker))

    def test_release_finished_follows_current(self):
        held = lease.acquire(anon())
        auth = ("--worker", held.worker, "--token", held.token)
        worker_claims.claim(held.worker, "issue:7", token=held.token)
        self.cli("set-current", *auth, "--ref", "issue:7", "--branch", "feat/x-7")
        self.assertEqual(worker_claims.release_finished(held.worker), [])
        self.cli("clear-current", *auth)
        self.assertEqual(worker_claims.release_finished(held.worker), ["issue:7"])


class StatusTest(StateDirCase):
    def test_status_finds_every_worker(self):
        running = lease.acquire(live_session("a"), requested="worker-4")
        worker_claims.claim(running.worker, "pr:1", token=running.token)
        self.set_state("worker-9", {"current": {"ref": "issue:2"}})
        status = worker_state.status()
        self.assertEqual(set(status["workers"]), {"worker-4", "worker-9"})
        self.assertTrue(status["workers"]["worker-4"]["tickRunning"])
        self.assertEqual(status["workers"]["worker-4"]["claims"], ["pr:1"])
        self.assertFalse(status["workers"]["worker-9"]["slotLive"])
        self.assertEqual(status["workers"]["worker-9"]["current"], {"ref": "issue:2"})

    def test_shared_state_keeps_only_open_questions(self):
        shared = worker_state.shared_path()
        shared.parent.mkdir(parents=True, exist_ok=True)
        shared.write_text(json.dumps({
            "schedulers": [{"kind": "process", "id": "1"}],
            "ciAttempts": {"7": 2},
            "needsUser": [{"ref": "issue:1", "question": "q", "since": "s"}],
        }))
        worker_state.clear_legacy_question("issue:2")
        self.assertEqual(set(json.loads(shared.read_text())), {"needsUser"})
        self.assertNotIn("schedulers", worker_state.status())

    def test_legacy_questions_are_listed_until_cleared(self):
        shared = worker_state.shared_path()
        shared.parent.mkdir(parents=True, exist_ok=True)
        shared.write_text(json.dumps({
            "needsUser": [{"ref": "issue:1", "question": "q", "since": "s"}],
        }))
        self.assertEqual(len(worker_state.status()["needsUser"]), 1)
        worker_state.clear_legacy_question("issue:1")
        self.assertNotIn("needsUser", worker_state.status())
        self.assertEqual(json.loads(shared.read_text()), {})


def _git(cwd, *args):
    return subprocess.run(
        ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", *args],
        cwd=str(cwd), check=True, capture_output=True, text=True,
    ).stdout.strip()


class WorktreeIsolationTest(StateDirCase):
    def setUp(self):
        super().setUp()
        self.remote = self.root / "remote.git"
        _git(self.root, "init", "-q", "--bare", "-b", "main", str(self.remote))
        self.main = self.root / "repo"
        _git(self.root, "clone", "-q", str(self.remote), str(self.main))
        # The takeover commit follows the repository's signing configuration;
        # the machine's own must not reach these tests.
        _git(self.main, "config", "commit.gpgsign", "false")
        (self.main / "file.txt").write_text("base\n")
        _git(self.main, "add", "file.txt")
        _git(self.main, "commit", "-qm", "base")
        _git(self.main, "push", "-q", "origin", "HEAD:refs/heads/main")
        _git(self.main, "push", "-q", "origin", "HEAD:refs/heads/fix/a-1")
        _git(self.main, "fetch", "-q", "origin")
        self.trees = self.root / "repo.worktrees"
        for name in ("worker", "worker-2"):
            _git(self.main, "worktree", "add", "-q", "--detach", str(self.trees / name), "origin/main")

    def wt(self, name):
        return self.trees / name

    def run_tool(self, *args):
        with patch("sys.stdout") as out:
            lines = []
            out.write.side_effect = lines.append
            code = worker_worktree.main(list(args))
        return code, "".join(lines)

    def reset(self, held, wt=None):
        return self.run_tool("reset", "--worker", held.worker, "--token", held.token, "--wt", str(wt or self.wt(held.worker)))

    def switch(self, held, branch="fix/a-1"):
        return self.run_tool("switch", "--worker", held.worker, "--token", held.token,
                             "--wt", str(self.wt(held.worker)), "--branch", branch)

    def test_lost_lease_cannot_reset_the_new_owners_changes(self):
        old = lease.acquire(anon("old"), requested="worker")
        self.age("worker", worker_state.LEASE_TTL_SECONDS + 60)
        lease.acquire(anon("new"), requested="worker")
        edited = self.wt("worker") / "file.txt"
        edited.write_text("new owner's uncommitted work\n")
        code, out = self.reset(old)
        self.assertEqual(code, worker_state.EXIT_LEASE_LOST)
        self.assertIn("LEASE LOST", out)
        self.assertEqual(edited.read_text(), "new owner's uncommitted work\n")

    def test_token_of_one_slot_cannot_reset_another_slots_worktree(self):
        held = lease.acquire(anon(), requested="worker")
        edited = self.wt("worker-2") / "file.txt"
        edited.write_text("other run's work\n")
        code, _ = self.reset(held, wt=self.wt("worker-2"))
        self.assertEqual(code, worker_worktree.EXIT_ERROR)
        self.assertEqual(edited.read_text(), "other run's work\n")

    def test_reset_saves_an_earlier_runs_changes_before_discarding(self):
        held = lease.acquire(anon(), requested="worker")
        wt = self.wt("worker")
        (wt / "file.txt").write_text("left behind\n")
        (wt / "untracked.txt").write_text("also left behind\n")
        code, out = self.reset(held)
        self.assertEqual(code, 0, out)
        self.assertIn("RESCUED", out)
        self.assertEqual((wt / "file.txt").read_text(), "base\n")
        self.assertFalse((wt / "untracked.txt").exists())
        _git(wt, "stash", "apply", "--index", out.split()[1])
        self.assertEqual((wt / "file.txt").read_text(), "left behind\n")
        self.assertEqual((wt / "untracked.txt").read_text(), "also left behind\n")

    def test_reset_recovers_from_an_abandoned_rebase(self):
        held = lease.acquire(anon(), requested="worker")
        wt = self.wt("worker")
        _git(wt, "switch", "-q", "-c", "side")
        (wt / "file.txt").write_text("side\n")
        _git(wt, "commit", "-qam", "side")
        _git(wt, "switch", "-q", "--detach", "origin/main")
        (wt / "file.txt").write_text("other\n")
        _git(wt, "commit", "-qam", "other")
        with self.assertRaises(subprocess.CalledProcessError):
            _git(wt, "rebase", "side")
        code, out = self.reset(held)
        self.assertEqual(code, 0, out)
        self.assertEqual(_git(wt, "status", "--porcelain"), "")

    def test_reset_never_touches_current_work(self):
        held = lease.acquire(anon(), requested="worker")
        self.set_state("worker", {"current": {"ref": "issue:1"}})
        edited = self.wt("worker") / "file.txt"
        edited.write_text("work in progress\n")
        code, out = self.reset(held)
        self.assertEqual(code, 0)
        self.assertIn("READY", out)
        self.assertEqual(edited.read_text(), "work in progress\n")

    def test_switch_keeps_a_ref_to_unpushed_commits(self):
        wt = self.wt("worker")
        _git(wt, "switch", "-q", "-C", "fix/a-1", "origin/fix/a-1")
        (wt / "file.txt").write_text("never pushed\n")
        _git(wt, "commit", "-qam", "unpushed")
        unpushed = _git(wt, "rev-parse", "HEAD")
        _git(wt, "switch", "-q", "--detach")
        held = lease.acquire(anon(), requested="worker")
        code, out = self.switch(held)
        self.assertEqual(code, 0, out)
        self.assertEqual(_git(wt, "rev-parse", "HEAD"), _git(wt, "rev-parse", "origin/fix/a-1"))
        ref = f"refs/worker-loop/rescued/fix/a-1/{unpushed}"
        self.assertIn(ref, out)
        self.assertEqual(_git(wt, "rev-parse", ref), unpushed)

    def test_switch_saves_nothing_when_everything_is_pushed(self):
        _git(self.wt("worker"), "switch", "-q", "-C", "fix/a-1", "origin/fix/a-1")
        _git(self.wt("worker"), "switch", "-q", "--detach")
        code, out = self.switch(lease.acquire(anon(), requested="worker"))
        self.assertEqual(code, 0, out)
        self.assertNotIn("saved", out)
        self.assertEqual(_git(self.main, "for-each-ref", "refs/worker-loop"), "")

    def test_branch_of_a_live_run_is_not_taken(self):
        other = lease.acquire(live_session("other"), requested="worker-2")
        _git(self.wt(other.worker), "switch", "-q", "-C", "fix/a-1", "origin/fix/a-1")
        me = lease.acquire(anon("me"), requested="worker")
        code, out = self.switch(me)
        self.assertEqual(code, worker_worktree.EXIT_BRANCH_BUSY)
        self.assertIn("BRANCH BUSY", out)
        self.assertEqual(_git(self.wt(other.worker), "branch", "--show-current"), "fix/a-1")

    def test_branch_reserved_by_an_abandoned_current_is_not_taken(self):
        _git(self.wt("worker-2"), "switch", "-q", "-C", "fix/a-1", "origin/fix/a-1")
        self.set_state("worker-2", {"current": {"ref": "issue:1", "branch": "fix/a-1"}})
        me = lease.acquire(anon("me"), requested="worker")
        self.assertEqual(self.switch(me)[0], worker_worktree.EXIT_BRANCH_BUSY)

    def test_branch_left_in_an_idle_clean_slot_is_freed(self):
        _git(self.wt("worker-2"), "switch", "-q", "-C", "fix/a-1", "origin/fix/a-1")
        me = lease.acquire(anon("me"), requested="worker")
        code, out = self.switch(me)
        self.assertEqual(code, 0, out)
        self.assertIn("SWITCHED", out)
        self.assertEqual(_git(self.wt("worker"), "branch", "--show-current"), "fix/a-1")
        self.assertEqual(_git(self.wt("worker-2"), "branch", "--show-current"), "")

    def test_branch_in_a_dirty_idle_slot_stays_there(self):
        _git(self.wt("worker-2"), "switch", "-q", "-C", "fix/a-1", "origin/fix/a-1")
        edited = self.wt("worker-2") / "file.txt"
        edited.write_text("left behind\n")
        me = lease.acquire(anon("me"), requested="worker")
        code, out = self.switch(me)
        self.assertEqual(code, 0, out)
        self.assertIn("DETACHED", out)
        self.assertEqual(edited.read_text(), "left behind\n")

    def test_branch_in_the_users_checkout_is_left_alone(self):
        _git(self.main, "switch", "-q", "-C", "fix/a-1", "origin/fix/a-1")
        me = lease.acquire(anon("me"), requested="worker")
        code, out = self.switch(me)
        self.assertEqual(code, 0, out)
        self.assertIn("DETACHED", out)
        self.assertEqual(_git(self.main, "branch", "--show-current"), "fix/a-1")
        # The printed push must work from the detached worktree.
        command = out[out.index("git push"):].rstrip(")\n").split()[2:]
        (self.wt("worker") / "file.txt").write_text("fix\n")
        _git(self.wt("worker"), "commit", "-qam", "fix")
        _git(self.wt("worker"), "push", "-q", *command)
        self.assertEqual(
            _git(self.remote, "rev-parse", "refs/heads/fix/a-1"), _git(self.wt("worker"), "rev-parse", "HEAD")
        )

    ORPHANED_AGE = worker_slots.DEFAULT_ORPHAN_AFTER_SECONDS + 60

    def leave_orphan(self, owner=None, age=ORPHANED_AGE):
        """A run in `worker` that committed, left changes, and died on fix/a-1."""
        dead = lease.acquire(owner or anon("dead"), requested="worker")
        wt = self.wt("worker")
        _git(wt, "switch", "-q", "-C", "fix/a-1", "origin/fix/a-1")
        (wt / "file.txt").write_text("committed, never pushed\n")
        _git(wt, "commit", "-qam", "unpushed")
        (wt / "file.txt").write_text("uncommitted\n")
        (wt / "new.txt").write_text("untracked\n")
        self.set_state("worker", {"current": {"ref": "issue:1", "branch": "fix/a-1"}})
        self.assertIsNone(worker_claims.claim("worker", "issue:1", token=dead.token))
        self.age("worker", age)
        # A dead run took its heartbeat with it. Without this the aged lease is
        # renewed by a live writer and the takeover tests measure heartbeat
        # timing instead of liveness (#3031 G1.1).
        lease_heartbeat.stop("worker")
        return dead

    def takeover(self, held, *extra):
        return self.run_tool("takeover", "--worker", held.worker, "--token", held.token,
                             "--wt", str(self.wt(held.worker)), "--from", "worker", *extra)

    def test_takeover_resumes_an_orphaned_slots_work(self):
        dead = self.leave_orphan()
        unpushed = _git(self.wt("worker"), "rev-parse", "HEAD")
        me = lease.acquire(anon("me"), requested="worker-2")
        code, out = self.takeover(me)
        self.assertEqual(code, 0, out)
        self.assertIn("TOOK OVER issue:1 from worker on fix/a-1", out)
        mine = self.wt("worker-2")
        self.assertEqual(_git(mine, "branch", "--show-current"), "fix/a-1")
        self.assertEqual(_git(mine, "rev-parse", "HEAD~1"), unpushed)
        self.assertEqual((mine / "file.txt").read_text(), "uncommitted\n")
        self.assertEqual((mine / "new.txt").read_text(), "untracked\n")
        self.assertEqual(_git(self.wt("worker"), "branch", "--show-current"), "")
        self.assertEqual(worker_claims.load_claims()["issue:1"]["worker"], "worker-2")
        self.assertIsNone(worker_slots.get_current("worker"))
        self.assertEqual(
            worker_slots.get_current("worker-2"),
            {"ref": "issue:1", "branch": "fix/a-1"},
        )
        self.assertFalse(lease.renew("worker", dead.token), "the dead run must be fenced")
        self.assertEqual(worker_slots.orphaned_slots(), [])

    def test_takeover_of_a_run_that_died_mid_rebase(self):
        self.leave_orphan()
        dead_wt = self.wt("worker")
        _git(dead_wt, "checkout", "--", "file.txt")
        (dead_wt / "new.txt").unlink()
        unpushed = _git(dead_wt, "rev-parse", "HEAD")
        _git(dead_wt, "switch", "-q", "-c", "conflicting", "origin/fix/a-1")
        (dead_wt / "file.txt").write_text("conflicting change\n")
        _git(dead_wt, "commit", "-qam", "conflicting")
        _git(dead_wt, "switch", "-q", "fix/a-1")
        rebase = subprocess.run(["git", "-C", str(dead_wt), "rebase", "conflicting"], capture_output=True)
        self.assertNotEqual(rebase.returncode, 0, "the rebase must stop on a conflict")
        self.assertEqual(_git(dead_wt, "branch", "--show-current"), "")

        code, out = self.takeover(lease.acquire(anon("me"), requested="worker-2"))
        self.assertEqual(code, 0, out)
        mine = self.wt("worker-2")
        self.assertEqual(_git(mine, "branch", "--show-current"), "fix/a-1")
        self.assertEqual(_git(mine, "rev-parse", "HEAD"), unpushed)
        self.assertEqual((mine / "file.txt").read_text(), "committed, never pushed\n")
        self.assertEqual(worker_claims.load_claims()["issue:1"]["worker"], "worker-2")
        self.assertEqual(worker_slots.orphaned_slots(), [])

    def test_failed_takeover_after_the_fence_keeps_the_work_reported(self):
        dead = self.leave_orphan()
        me = lease.acquire(anon("me"), requested="worker-2")
        with patch.object(worker_worktree, "_commit_wip", side_effect=worker_worktree.WorktreeError("boom")):
            code, out = self.takeover(me)
        self.assertEqual(code, worker_worktree.EXIT_ERROR, out)
        self.assertEqual([o["worker"] for o in worker_slots.orphaned_slots()], ["worker"])
        self.assertEqual(worker_claims.load_claims()["issue:1"]["worker"], "worker")
        self.assertFalse(lease.renew("worker", dead.token), "the dead run must stay fenced")

        code, out = self.takeover(me)
        self.assertEqual(code, 0, out)
        self.assertEqual(worker_claims.load_claims()["issue:1"]["worker"], "worker-2")

    def test_takeover_writes_nothing_when_the_taker_loses_its_slot(self):
        # Round 2 G1.2: takeover ran long git steps, then wrote `current` and
        # the claim with no token check. A taker whose heartbeat died and
        # whose slot was then taken over must hand over nothing at all.
        self.leave_orphan()
        me = lease.acquire(anon("me"), requested="worker-2")
        commit_wip = worker_worktree._commit_wip

        def steals_my_slot_meanwhile(dead_wt, dead):
            # The takeover outlived my heartbeat: the lease expired and a new
            # tick took worker-2. My token now names someone else's record.
            self.age("worker-2", worker_state.LEASE_TTL_SECONDS + 60)
            lease_heartbeat.stop("worker-2", me.token)
            worker_slots.acquire_slot(anon("new"), "new-token", "worker-2")
            return commit_wip(dead_wt, dead)

        with patch.object(worker_worktree, "_commit_wip", side_effect=steals_my_slot_meanwhile):
            code, out = self.takeover(me)
        self.assertEqual(code, worker_state.EXIT_LEASE_LOST, out)
        self.assertIn("LEASE LOST", out)
        self.assertEqual(worker_claims.load_claims()["issue:1"]["worker"], "worker")
        self.assertEqual(worker_slots.get_current("worker-2"), None, "my claim must not land on the new owner")
        self.assertEqual([o["worker"] for o in worker_slots.orphaned_slots()], ["worker"])

    def test_a_tick_during_the_handoff_does_not_get_the_dead_slot(self):
        self.leave_orphan()
        me = lease.acquire(anon("me"), requested="worker-2")
        commit_wip = worker_worktree._commit_wip
        started = []

        def tick_starts_meanwhile(dead_wt, dead):
            started.append(lease.acquire(anon("new")))
            return commit_wip(dead_wt, dead)

        with patch.object(worker_worktree, "_commit_wip", side_effect=tick_starts_meanwhile):
            code, out = self.takeover(me)
        self.assertEqual(code, 0, out)
        self.assertNotEqual(started[0].worker, "worker")
        self.assertIsNone(worker_slots.get_current(started[0].worker))
        self.assertEqual(
            worker_slots.get_current("worker-2"),
            {"ref": "issue:1", "branch": "fix/a-1"},
        )
        self.assertNotIn("worker", worker_slots.load_records(), "the handoff lease must be released")

    def test_recently_dead_slot_is_not_taken_over(self):
        self.leave_orphan(age=worker_state.LEASE_TTL_SECONDS + 60)
        me = lease.acquire(anon("me"), requested="worker-2")
        code, out = self.takeover(me)
        self.assertEqual(code, worker_worktree.EXIT_BRANCH_BUSY, out)
        self.assertIn("NOT ORPHANED worker", out)
        self.assertEqual(_git(self.wt("worker"), "branch", "--show-current"), "fix/a-1")
        self.assertEqual(worker_claims.load_claims()["issue:1"]["worker"], "worker")

    def test_orphan_threshold_is_configurable(self):
        self.leave_orphan(age=worker_state.LEASE_TTL_SECONDS + 60)
        me = lease.acquire(anon("me"), requested="worker-2")
        with patch.dict(os.environ, {worker_slots.ORPHAN_AFTER_ENV: str(worker_state.LEASE_TTL_SECONDS)}):
            self.assertEqual([o["worker"] for o in worker_slots.orphaned_slots()], ["worker"])
        code, out = self.takeover(me, "--orphan-after", str(worker_state.LEASE_TTL_SECONDS))
        self.assertEqual(code, 0, out)

    def test_live_pid_bound_run_is_never_orphaned(self):
        self.leave_orphan(owner=live_session("dead"))
        self.assertEqual(worker_slots.orphaned_slots(), [])
        code, out = self.takeover(lease.acquire(anon("me"), requested="worker-2"))
        self.assertEqual(code, worker_worktree.EXIT_BRANCH_BUSY, out)
        self.assertEqual((self.wt("worker") / "file.txt").read_text(), "uncommitted\n")

    def test_slot_without_current_work_is_not_orphaned(self):
        self.leave_orphan()
        self.set_state("worker", {"current": None})
        self.assertEqual(worker_slots.orphaned_slots(), [])

    def test_takeover_refuses_while_this_slot_has_its_own_work(self):
        self.leave_orphan()
        me = lease.acquire(anon("me"), requested="worker-2")
        self.set_state("worker-2", {"current": {"ref": "issue:2", "branch": "fix/b-2"}})
        code, out = self.takeover(me)
        self.assertEqual(code, worker_worktree.EXIT_ERROR, out)
        self.assertEqual(worker_slots.orphaned_slots()[0]["worker"], "worker")

    def test_status_reports_orphaned_slots(self):
        self.leave_orphan()
        report = worker_state.status()
        self.assertEqual([(o["worker"], o["ref"]) for o in report["orphaned"]], [("worker", "issue:1")])
        self.assertTrue(report["workers"]["worker"]["orphaned"])


class BusyBranchesTest(StateDirCase):
    """`busy_branches` (#3823): the dispatcher's view of `switch`'s BRANCH BUSY rule."""

    def setUp(self):
        super().setUp()
        cwd = os.getcwd()
        self.addCleanup(os.chdir, cwd)
        self.remote = self.root / "remote.git"
        _git(self.root, "init", "-q", "--bare", "-b", "main", str(self.remote))
        self.main = self.root / "repo"
        _git(self.root, "clone", "-q", str(self.remote), str(self.main))
        _git(self.main, "config", "commit.gpgsign", "false")
        (self.main / "file.txt").write_text("base\n")
        _git(self.main, "add", "file.txt")
        _git(self.main, "commit", "-qm", "base")
        _git(self.main, "push", "-q", "origin", "HEAD:refs/heads/main")
        _git(self.main, "push", "-q", "origin", "HEAD:refs/heads/fix/a-1")
        _git(self.main, "fetch", "-q", "origin")
        self.trees = self.root / "repo.worktrees"
        for name in ("worker", "worker-2"):
            _git(self.main, "worktree", "add", "-q", "--detach", str(self.trees / name), "origin/main")
        # default_worktree resolves the repository from the cwd.
        os.chdir(self.main)

    def wt(self, name):
        return self.trees / name

    def checkout(self, name, branch):
        _git(self.wt(name), "switch", "-q", "-c", branch, f"origin/{branch}")

    def test_live_slots_branch_is_busy(self):
        lease.acquire(anon("runner"), requested="worker-2")
        self.checkout("worker-2", "fix/a-1")
        self.assertEqual(worker_worktree.busy_branches("worker"), {"fix/a-1": "worker-2"})

    def test_the_asking_slots_own_checkout_is_not_busy(self):
        lease.acquire(anon("me"), requested="worker")
        self.checkout("worker", "fix/a-1")
        self.assertEqual(worker_worktree.busy_branches("worker"), {})

    def test_a_dead_slot_without_current_frees_its_branch(self):
        lease.acquire(anon("dead"), requested="worker-2")
        self.checkout("worker-2", "fix/a-1")
        self.age("worker-2", worker_state.LEASE_TTL_SECONDS + 60)
        self.assertEqual(worker_worktree.busy_branches("worker"), {})

    def test_a_dead_slot_with_current_still_holds_its_branch(self):
        lease.acquire(anon("dead"), requested="worker-2")
        self.checkout("worker-2", "fix/a-1")
        self.set_state("worker-2", {"current": {"ref": "issue:1", "branch": "fix/a-1"}})
        self.age("worker-2", worker_state.LEASE_TTL_SECONDS + 60)
        self.assertEqual(worker_worktree.busy_branches("worker"), {"fix/a-1": "worker-2"})

    def test_detached_and_non_slot_worktrees_are_not_busy(self):
        lease.acquire(anon("live"), requested="worker-2")  # live, but detached
        _git(self.main, "worktree", "add", "-q", "-b", "side", str(self.trees / "user-thing"), "origin/main")
        self.assertEqual(worker_worktree.busy_branches("worker"), {})


if __name__ == "__main__":
    unittest.main()
