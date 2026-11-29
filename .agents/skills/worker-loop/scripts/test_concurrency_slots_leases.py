#!/usr/bin/env python3
"""Concurrency tests: tick slots, leases, lock release on errors, and lease_run.

Shared setup: concurrency_case.py.
"""
import multiprocessing
import os
import subprocess
import sys
import time
import unittest
from unittest.mock import MagicMock, patch

import lease
import lease_run
import tick_gate
import tick_lock
import worker_claims
import worker_slots
import worker_state
from concurrency_case import (
    _IDENTITY_ENVS,
    SCRIPTS,
    StateDirCase,
    anon,
    live_session,
    session,
)
from worker_slots import SlotBusy
from worker_state import Owner


class LongRunningTickTest(StateDirCase):
    def test_same_session_cannot_start_a_second_tick(self):
        held = lease.acquire(session())
        with self.assertRaises(SlotBusy) as cm:
            lease.acquire(session())
        self.assertEqual(cm.exception.reason, "same-session")
        self.assertEqual(set(worker_slots.load_slots()), {held.worker})

    def test_same_session_past_the_ttl_replaces_its_own_abandoned_tick(self):
        old = lease.acquire(session())
        self.age(old.worker, worker_state.LEASE_TTL_SECONDS + 60)
        new = lease.acquire(session())
        self.assertEqual(new.worker, old.worker)
        self.assertNotEqual(new.token, old.token)
        self.assertFalse(lease.renew(old.worker, old.token))

    def test_live_session_past_the_ttl_replaces_its_own_abandoned_tick(self):
        # Its lock is live at any age, so it must not be refused and strand the slot.
        old = lease.acquire(live_session())
        self.age(old.worker, worker_state.LEASE_TTL_SECONDS + 60)
        new = lease.acquire(live_session())
        self.assertEqual(new.worker, old.worker)
        self.assertEqual(set(worker_slots.load_slots()), {old.worker})
        self.assertTrue(lease.is_held_by(new.worker, new.token))
        self.assertFalse(lease.renew(old.worker, old.token))

    def test_live_session_recovers_a_lock_it_stranded_without_a_slot(self):
        old = lease.acquire(live_session())
        worker_slots.release_slot(old.worker, old.token)
        new = lease.acquire(live_session(), requested=old.worker)
        self.assertTrue(lease.is_held_by(old.worker, new.token))

    def test_another_live_sessions_lock_is_not_replaced(self):
        lock = lease.lock_path("worker")
        token = tick_lock.acquire(lock, live_session("other"))
        self.assertIsNone(tick_lock.acquire(lock, live_session("me")))
        self.assertTrue(tick_lock.holds(lock, token))

    def test_shared_app_owner_does_not_replace_a_running_lock(self):
        # Several ticks of one app share this ID, so it cannot prove abandonment.
        app = Owner("app:1", "app", os.getpid(), None, True)
        lock = lease.lock_path("worker")
        token = tick_lock.acquire(lock, app)
        self.assertIsNone(tick_lock.acquire(lock, app))
        self.assertTrue(tick_lock.holds(lock, token))

    def test_live_session_keeps_its_slot_past_the_ttl(self):
        running = lease.acquire(live_session("long"))
        self.age(running.worker, 7 * 24 * 3600)
        other = lease.acquire(anon("other"))
        self.assertNotEqual(other.worker, running.worker)
        self.assertTrue(lease.renew(running.worker, running.token))

    def test_renewal_keeps_an_anonymous_tick_past_the_original_ttl(self):
        running = lease.acquire(anon("long"))
        self.age(running.worker, worker_state.LEASE_TTL_SECONDS - 60)
        self.assertTrue(lease.renew(running.worker, running.token))
        self.age(running.worker, 120)  # 31 minutes after start, 2 after renewal
        self.assertNotEqual(lease.acquire(anon("other")).worker, running.worker)

    def test_unrenewed_anonymous_tick_is_taken_over(self):
        running = lease.acquire(anon("gone"))
        self.age(running.worker, worker_state.LEASE_TTL_SECONDS + 60)
        self.assertEqual(lease.acquire(anon("next")).worker, running.worker)
        self.assertFalse(lease.renew(running.worker, running.token))

    def test_reused_pid_does_not_keep_a_lease(self):
        reused = Owner("session:old", "session", os.getpid(), "not-this-process-start-time", True)
        held = lease.acquire(reused)
        self.assertEqual(lease.acquire(anon("next")).worker, held.worker)

    def test_busy_reason_names_the_actual_conflict(self):
        lease.acquire(live_session("a"), requested="worker-5")
        with self.assertRaises(SlotBusy) as cm:
            lease.acquire(anon("b"), requested="worker-5")
        self.assertEqual(cm.exception.reason, "slot-held")

    def test_session_can_run_two_workers_only_by_pinning(self):
        self.assertEqual(lease.acquire(session(), requested="worker").worker, "worker")
        self.assertEqual(lease.acquire(session(), requested="worker-2").worker, "worker-2")


class LateReleaseTest(StateDirCase):
    def takeover(self):
        old = lease.acquire(anon("old"))
        self.age(old.worker, worker_state.LEASE_TTL_SECONDS + 60)
        return old, lease.acquire(anon("new"))

    def test_old_owner_cannot_unlock_the_new_owner(self):
        old, new = self.takeover()
        worker_claims.claim(new.worker, "pr:7")
        self.set_state(new.worker, {"current": {"ref": "issue:9", "branch": "new-owners"}})
        code, out = self.gate("--worker", old.worker, "--token", old.token, "--update", "--unlock")
        self.assertEqual(code, tick_gate.EXIT_LEASE_LOST)
        self.assertIn("LEASE LOST", out)
        self.assertTrue(lease.is_held_by(new.worker, new.token))
        self.assertIn("pr:7", worker_claims.load_claims())
        self.assertEqual(worker_state.read_json(worker_state.state_path(new.worker)), {"current": {"ref": "issue:9", "branch": "new-owners"}})

    def test_old_owner_cannot_renew_or_release_primitives(self):
        old, new = self.takeover()
        lock = lease.lock_path(new.worker)
        self.assertFalse(tick_lock.renew(lock, old.token))
        self.assertFalse(tick_lock.release(lock, old.token))
        self.assertFalse(worker_slots.release_slot(new.worker, old.token))
        lease.release(old.worker, old.token)
        self.assertTrue(lease.is_held_by(new.worker, new.token))

    def test_unlock_without_a_token_changes_nothing(self):
        held = lease.acquire(anon())
        code, _ = self.gate("--worker", held.worker, "--unlock")
        self.assertEqual(code, tick_gate.EXIT_LEASE_LOST)
        self.assertTrue(lease.is_held_by(held.worker, held.token))

    def test_renew_reports_a_lost_lease(self):
        old, new = self.takeover()
        self.assertEqual(self.gate("--worker", old.worker, "--token", old.token, "--renew")[0], tick_gate.EXIT_LEASE_LOST)
        self.assertEqual(self.gate("--worker", new.worker, "--token", new.token, "--renew")[0], tick_gate.EXIT_RUN)

    def test_claim_with_a_lost_token_is_refused(self):
        old, new = self.takeover()
        result = subprocess.run(
            [sys.executable, str(SCRIPTS / "worker_state.py"), "claim",
             "--worker", old.worker, "--token", old.token, "--ref", "issue:1"],
            capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, worker_state.EXIT_LEASE_LOST)
        self.assertEqual(worker_claims.load_claims(), {})

    def test_force_unlock_is_the_explicit_operator_path(self):
        held = lease.acquire(live_session())
        self.assertEqual(self.gate("--worker", held.worker, "--force-unlock")[0], 0)
        self.assertFalse(lease.is_held_by(held.worker, held.token))


def _acquire_in_process(root, requested, name, barrier, results):
    os.environ["LOOP_STATE_DIR"] = root
    for env_name in _IDENTITY_ENVS:
        os.environ.pop(env_name, None)
    barrier.wait()
    try:
        held = lease.acquire(Owner(f"anon:{name}", "anon"), requested=requested)
        results.put(("held", held.worker, held.token))
    except SlotBusy as e:
        results.put(("busy", e.reason, None))


class ConcurrentAcquireTest(StateDirCase):
    def race(self, requested, count=8):
        ctx = multiprocessing.get_context("spawn")
        barrier, results = ctx.Barrier(count), ctx.Queue()
        procs = [
            ctx.Process(target=_acquire_in_process, args=(str(self.root), requested, str(i), barrier, results))
            for i in range(count)
        ]
        for proc in procs:
            proc.start()
        outcomes = [results.get(timeout=60) for _ in procs]
        for proc in procs:
            proc.join(timeout=60)
            self.assertEqual(proc.exitcode, 0)
        return outcomes

    def test_one_winner_for_a_pinned_slot(self):
        outcomes = self.race("worker")
        winners = [o for o in outcomes if o[0] == "held"]
        self.assertEqual(len(winners), 1)
        self.assertEqual({o[1] for o in outcomes if o[0] == "busy"}, {"slot-held"})
        self.assertTrue(lease.is_held_by("worker", winners[0][2]))

    def test_auto_assignment_gives_every_tick_its_own_slot(self):
        outcomes = self.race(None)
        self.assertEqual({o[0] for o in outcomes}, {"held"})
        self.assertEqual(len({o[1] for o in outcomes}), len(outcomes))

    def test_one_winner_for_one_claim(self):
        ctx = multiprocessing.get_context("spawn")
        barrier, results = ctx.Barrier(8), ctx.Queue()
        procs = [
            ctx.Process(target=_claim_in_process, args=(str(self.root), f"w{i}", barrier, results))
            for i in range(8)
        ]
        for proc in procs:
            proc.start()
        outcomes = [results.get(timeout=60) for _ in procs]
        for proc in procs:
            proc.join(timeout=60)
        self.assertEqual(sum(1 for holder in outcomes if holder is None), 1)

    def test_a_crashed_mutex_holder_blocks_nobody(self):
        code = (
            "import sys,os,time; sys.path.insert(0, sys.argv[1]);"
            "import worker_state; from pathlib import Path;"
            "m=worker_state.exclusive(Path(sys.argv[2])); m.__enter__();"
            "print('held',flush=True); os._exit(9)"
        )
        lock = self.root / "m.lock"
        out = subprocess.run([sys.executable, "-c", code, str(SCRIPTS), str(lock)], capture_output=True, text=True)
        self.assertEqual((out.returncode, out.stdout.strip()), (9, "held"))
        with worker_state.exclusive(lock, timeout=1.0):
            pass


def _claim_in_process(root, worker, barrier, results):
    os.environ["LOOP_STATE_DIR"] = root
    barrier.wait()
    results.put(worker_claims.claim(worker, "issue:1"))


class ErrorExitTest(StateDirCase):
    def _stub_gh(self):
        bin_dir = self.root / "stubbin"
        bin_dir.mkdir()
        if sys.platform == "win32":
            (bin_dir / "gh.cmd").write_text("@exit /b 1\r\n")
        else:
            gh = bin_dir / "gh"
            gh.write_text("#!/bin/sh\nexit 1\n")
            gh.chmod(0o755)
        # On Windows CreateProcess never executes the .cmd stub, so the real gh
        # runs there; invalid tokens make it fail the same way the stub does.
        return {
            "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
            "GH_TOKEN": "invalid-token-for-test",
            "GITHUB_TOKEN": "invalid-token-for-test",
        }

    def assert_nothing_held(self):
        self.assertEqual(worker_slots.load_slots(), {})
        self.assertFalse(tick_lock.is_held(lease.lock_path("worker")))

    def test_github_failure_releases_slot_and_lock(self):
        code, out = self.gate("--lock", env=self._stub_gh())
        self.assertEqual(code, tick_gate.EXIT_ERROR, out)
        self.assert_nothing_held()

    def test_corrupt_state_releases_slot_and_lock(self):
        path = worker_state.state_path("worker")
        path.parent.mkdir(parents=True)
        path.write_text("{broken")
        code, _ = self.gate("--lock", "--worker", "worker")
        self.assertEqual(code, tick_gate.EXIT_ERROR)
        self.assertEqual(path.read_text(), "{broken")
        self.assert_nothing_held()

    def test_corrupt_claims_releases_the_lease_before_any_work(self):
        worker_claims.claims_path().write_text("{broken")
        with self.assertRaises(worker_state.StateFileCorrupt):
            lease.acquire(anon())
        self.assert_nothing_held()

    def test_noop_releases_slot_and_lock(self):
        with patch.object(tick_gate.next_item, "next_item", return_value=None), \
             patch("sys.argv", ["tick_gate.py", "--lock"]), self.assertRaises(SystemExit) as cm:
            tick_gate.main()
        self.assertEqual(cm.exception.code, tick_gate.EXIT_NOOP)
        self.assert_nothing_held()

    def test_unexpected_exception_after_lock_releases(self):
        with patch.object(tick_gate.next_item, "next_item", side_effect=KeyError("boom")), \
             patch("sys.argv", ["tick_gate.py", "--lock"]), self.assertRaises(SystemExit) as cm:
            tick_gate.main()
        self.assertEqual(cm.exception.code, tick_gate.EXIT_ERROR)
        self.assert_nothing_held()

    def test_corrupt_claims_is_not_reported_as_held(self):
        worker_claims.claims_path().write_text("{broken")
        result = subprocess.run(
            [sys.executable, str(SCRIPTS / "worker_state.py"), "claim", "--worker", "w", "--ref", "issue:1"],
            capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertEqual(worker_claims.claims_path().read_text(), "{broken")


class LeaseRunTest(StateDirCase):
    def test_a_transient_write_error_does_not_end_the_run(self):
        # #3079: the initial renewal has the same short-lived failure mode as the
        # background one, so one failed write must not end the tick.
        held = lease.acquire(anon())
        real_renew = lease.renew
        calls = []

        def renew_once_blocked(worker, token, state_file=None):
            calls.append(worker)
            if len(calls) == 1:
                raise PermissionError(13, "Access is denied")
            return real_renew(worker, token, state_file)

        with (
            patch.object(lease_run, "INITIAL_RENEW_DELAY_SECONDS", 0),
            patch.object(lease_run.lease, "renew", renew_once_blocked),
        ):
            self.assertTrue(lease_run._renew_before_starting(held.worker, held.token, None))

        self.assertEqual(len(calls), 2, "the failed attempt must be retried exactly once")

    def test_a_persistent_write_error_is_raised_after_the_last_attempt(self):
        renew = MagicMock(side_effect=PermissionError(13, "Access is denied"))
        with (
            patch.object(lease_run, "INITIAL_RENEW_DELAY_SECONDS", 0),
            patch.object(lease_run.lease, "renew", renew),
        ):
            with self.assertRaises(PermissionError):
                lease_run._renew_before_starting("worker", "token", None)

        self.assertEqual(renew.call_count, lease_run.INITIAL_RENEW_ATTEMPTS)

    def test_run_with_lease_renews_through_that_helper(self):
        # Proves the wiring: a renewal that does not hold stops the command here.
        renewed = []

        def not_held(*args):
            renewed.append(args)
            return False

        marker = self.root / "ran"
        with patch.object(lease_run, "_renew_before_starting", not_held):
            code = lease_run.run_with_lease(
                "worker", "token", self.py(f"open({str(marker)!r}, 'w')"), 60.0, dict(os.environ), None
            )

        self.assertEqual(code, lease_run.EXIT_LEASE_LOST)
        self.assertEqual(len(renewed), 1)
        self.assertFalse(marker.exists(), "the command must not run without a lease")

    def lease_run(self, *args, env=None, **kwargs):
        full_env = {**os.environ, "PYTHONDONTWRITEBYTECODE": "1", **(env or {})}
        return subprocess.run(
            [sys.executable, str(SCRIPTS / "lease_run.py"), *args],
            capture_output=True, text=True, env=full_env, timeout=60, **kwargs,
        )

    def py(self, code):
        return [sys.executable, "-c", code]

    def test_lost_lease_never_starts_the_command(self):
        old = lease.acquire(anon("old"))
        self.age(old.worker, worker_state.LEASE_TTL_SECONDS + 60)
        lease.acquire(anon("new"))
        marker = self.root / "ran"
        result = self.lease_run("--worker", old.worker, "--token", old.token, "--",
                                *self.py(f"open({str(marker)!r}, 'w')"))
        self.assertEqual(result.returncode, worker_state.EXIT_LEASE_LOST)
        self.assertFalse(marker.exists())

    def test_passes_the_commands_exit_code(self):
        held = lease.acquire(anon())
        result = self.lease_run("--worker", held.worker, "--token", held.token, "--", *self.py("raise SystemExit(7)"))
        self.assertEqual(result.returncode, 7)

    def test_a_long_command_keeps_the_lease_renewed(self):
        held = lease.acquire(anon())
        self.age(held.worker, worker_state.LEASE_TTL_SECONDS - 5)
        # The command waits until it sees the renewal in the lock file, so the test
        # passes on any machine speed and fails by timeout if renewal never happens.
        lock = lease.lock_path(held.worker)
        waits_for_renewal = (
            "import json,time,sys\n"
            f"p={str(lock)!r}\n"
            # Renewal replaces the file; on Windows a read can hit it mid-replace.
            "def r():\n"
            "    while True:\n"
            "        try: return json.load(open(p))['renewedAt']\n"
            "        except (OSError, ValueError): time.sleep(0.01)\n"
            "start=r()\n"
            "while r()==start: time.sleep(0.02)\n"
        )
        result = self.lease_run("--worker", held.worker, "--token", held.token, "--interval", "0.05", "--",
                                *self.py(waits_for_renewal))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(worker_state.lease_expired(tick_lock.read(lock)))

    def test_losing_the_lease_stops_the_command(self):
        held = lease.acquire(anon())
        marker = self.root / "started"
        sleeper = f"import time; open({str(marker)!r}, 'w').close(); time.sleep(300)"
        proc = subprocess.Popen(
            [sys.executable, str(SCRIPTS / "lease_run.py"), "--worker", held.worker, "--token", held.token,
             "--interval", "0.05", "--", *self.py(sleeper)],
            env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"}, stderr=subprocess.PIPE, text=True,
        )
        deadline = time.monotonic() + 30
        while not marker.exists():
            self.assertLess(time.monotonic(), deadline, "command never started")
            time.sleep(0.02)
        self.gate("--worker", held.worker, "--force-unlock")
        new = lease.acquire(anon("new"), requested=held.worker)
        _, stderr = proc.communicate(timeout=60)
        self.assertEqual(proc.returncode, worker_state.EXIT_LEASE_LOST, stderr)
        self.assertIn("LEASE LOST", stderr)
        self.assertTrue(lease.is_held_by(new.worker, new.token))

    INNER_TICK = (
        "import os,subprocess,sys\n"
        "gate=[sys.executable, sys.argv[1]]\n"
        "a=subprocess.run(gate+['--lock'],capture_output=True,text=True)\n"
        "b=subprocess.run(gate+['--unlock'],capture_output=True,text=True)\n"
        "c=subprocess.run(gate+['--renew'],capture_output=True,text=True)\n"
        "print(os.environ['WORKER_ID'])\n"
        "print('LOCK',a.returncode,a.stdout)\n"
        "print('UNLOCK',b.returncode,b.stdout)\n"
        "print('STILL_HELD',c.returncode)\n"
        "raise SystemExit(int(sys.argv[2]))\n"
    )

    def test_wrapper_passes_its_lease_to_its_own_tick(self):
        self.set_state("worker", {"current": {"ref": "issue:1"}})  # RUN without reaching GitHub
        result = self.lease_run("--acquire", "--", *self.py(self.INNER_TICK), str(SCRIPTS / "tick_gate.py"), "5")
        self.assertEqual(result.returncode, 5, result.stdout + result.stderr)
        self.assertNotIn("BUSY", result.stdout)
        self.assertIn("LOCK 0", result.stdout)
        self.assertIn("LOCK KEPT", result.stdout)
        self.assertIn("STILL_HELD 0", result.stdout)
        # The wrapper released on the way out, even though the command failed.
        self.assertEqual(worker_slots.load_slots(), {})
        self.assertFalse(tick_lock.is_held(lease.lock_path("worker")))

    def test_wrapper_reports_busy_without_running_the_command(self):
        lease.acquire(live_session("other"), requested="worker")
        marker = self.root / "ran"
        result = self.lease_run("--acquire", "--worker", "worker", "--", *self.py(f"open({str(marker)!r}, 'w')"))
        self.assertEqual(result.returncode, 2)
        self.assertIn("reason=slot-held", result.stdout)
        self.assertFalse(marker.exists())

    def test_leftover_inherited_token_is_not_trusted(self):
        running = lease.acquire(live_session("other"), requested="worker")
        self.set_state("worker", {"current": {"ref": "issue:1"}})
        code, out = self.gate("--lock", "--worker", "worker", env={"WORKER_LOOP_INHERITED_TOKEN": "leftover"})
        self.assertEqual(code, tick_gate.EXIT_BUSY, out)
        self.assertIn("reason=slot-held", out)
        self.assertTrue(lease.is_held_by(running.worker, running.token))


if __name__ == "__main__":
    unittest.main()
