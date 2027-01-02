#!/usr/bin/env python3
"""Tests for paths, JSON files, the mutex, claims, slots, and session identity."""
import contextlib
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import MagicMock, patch

import worker_claims
import worker_slots
import worker_state
from worker_state import Owner

# The reader in test_write_succeeds_while_a_reader_holds_the_file_open waits for a
# blocked rename; a rename that is never blocked is a failure, not a slow test.
READER_HOLD_TIMEOUT_SECONDS = 10.0


class WorkerStateTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        self.claims = self.root / "slots.json"

    def hold(self, worker):
        """Give `worker` a live lease (this process's PID), as a running tick has."""
        return worker_slots.acquire_slot(
            Owner(f"session:{worker}", "session", os.getpid(), None, True), "tick-token", worker,
            path=self.claims,
        )

    def test_records_are_keyed_per_worker(self):
        with patch.dict(os.environ, {"LOOP_STATE_DIR": str(self.root)}):
            self.assertNotEqual(worker_slots.slots_path(), self.root / "worker" / "slots.json")
            worker_slots.set_current("worker", {"ref": "issue:1"})
            worker_slots.set_current("worker-2", {"ref": "issue:2"})
            self.assertEqual(worker_slots.get_current("worker"), {"ref": "issue:1"})
            self.assertEqual(worker_slots.get_current("worker-2"), {"ref": "issue:2"})

    def test_worker_name_validation(self):
        self.assertEqual(worker_state.worker_name("worker-2"), "worker-2")
        for bad in ("../x", "Worker", "", "a b"):
            with self.assertRaises(ValueError):
                worker_state.worker_name(bad or "-")

    def test_claim_is_exclusive(self):
        self.hold("worker")
        self.hold("worker-2")
        self.assertIsNone(worker_claims.claim("worker", "issue:1", self.claims, token="tick-token"))
        self.assertIsNone(worker_claims.claim("worker", "issue:1", self.claims, token="tick-token"))
        self.assertEqual(worker_claims.claim("worker-2", "issue:1", self.claims, token="tick-token"), "worker")
        self.assertIsNone(worker_claims.claim("worker-2", "issue:2", self.claims, token="tick-token"))

    def test_release_only_by_holder(self):
        self.hold("worker")
        self.hold("worker-2")
        worker_claims.claim("worker", "pr:5", self.claims, token="tick-token")
        self.assertFalse(worker_claims.release("worker-2", "pr:5", self.claims, token="tick-token"))
        self.assertTrue(worker_claims.release("worker", "pr:5", self.claims, token="tick-token"))
        self.assertIsNone(worker_claims.claim("worker-2", "pr:5", self.claims, token="tick-token"))

    def _run_release_cli(self, extra_env):
        """Run `worker_state.py release` with a live lease and a held claim."""
        self.hold("worker")
        worker_claims.claim("worker", "pr:5", self.claims, token="tick-token")
        argv = [
            "worker_state.py", "release",
            "--worker", "worker",
            "--token", "tick-token",
            "--ref", "pr:5",
        ]
        out = io.StringIO()
        env = {"LOOP_STATE_DIR": str(self.root), **extra_env}
        with patch.dict(os.environ, env), patch.object(sys, "argv", argv):
            with contextlib.redirect_stdout(out):
                try:
                    worker_state.main()
                    code = 0
                except SystemExit as exc:
                    code = exc.code if isinstance(exc.code, int) else 0
        return code, out.getvalue()

    def test_release_suggests_next_item_without_claiming_it(self):
        # #3809: a runnable next item must appear as NEXT/HINT so the worker
        # continues instead of unlocking, and must NOT be auto-claimed.
        code, out = self._run_release_cli(
            {"WORKER_STATE_NEXT_ITEM": '{"kind": "issue", "number": 99, "url": "u"}'}
        )
        self.assertEqual(code, 0)
        self.assertIn("RELEASED", out)
        self.assertIn('NEXT {"kind": "issue", "number": 99, "url": "u"}', out)
        self.assertIn("HINT:", out)
        self.assertIn("--ref issue:99", out)
        claims = worker_claims.load_claims(self.claims)
        self.assertNotIn("issue:99", claims)
        self.assertNotIn("pr:5", claims)

    def test_release_without_next_item_prints_only_released(self):
        code, out = self._run_release_cli({"WORKER_STATE_NEXT_ITEM": '{"kind": "none"}'})
        self.assertEqual(code, 0)
        self.assertIn("RELEASED", out)
        self.assertNotIn("NEXT", out)
        self.assertNotIn("HINT", out)

    def test_release_survives_next_item_lookup_failure(self):
        # #3809: a GitHub/network failure in the lookup must not fail the
        # release or roll it back.
        code, out = self._run_release_cli({"WORKER_STATE_NEXT_ITEM_RAISES": "1"})
        self.assertEqual(code, 0)
        self.assertIn("RELEASED", out)
        self.assertNotIn("NEXT", out)

    def test_claimed_by_other(self):
        self.hold("worker")
        worker_claims.claim("worker", "issue:7", self.claims, token="tick-token")
        claims = worker_claims.load_claims(self.claims)
        self.assertIsNone(worker_claims.claimed_by_other(claims, "issue:7", "worker"))
        self.assertEqual(worker_claims.claimed_by_other(claims, "issue:7", "worker-2"), "worker")
        self.assertIsNone(worker_claims.claimed_by_other(claims, "issue:8", "worker-2"))

    def test_invalid_ref_is_rejected(self):
        with self.assertRaises(ValueError):
            worker_claims.claim("worker", "2547", self.claims, token="tick-token")

    def test_atomic_write_leaves_no_temp_files(self):
        worker_state.atomic_write_json(self.claims, {"a": 1})
        self.assertEqual(json.loads(self.claims.read_text(encoding="utf-8")), {"a": 1})
        self.assertEqual([p.name for p in self.root.iterdir()], ["slots.json"])

    def test_write_waits_for_a_reader_that_holds_the_file(self):
        # #3079: a reader holding the target open makes `os.replace` fail with
        # PermissionError on Windows until it closes. The write waits it out.
        real_replace = os.replace
        blocked = []

        def replace_once_blocked(src, dst):
            if not blocked:
                blocked.append(dst)
                raise PermissionError(13, "Access is denied")
            return real_replace(src, dst)

        with patch.object(worker_state.os, "replace", replace_once_blocked):
            worker_state.atomic_write_json(self.claims, {"a": 2})

        self.assertEqual(json.loads(self.claims.read_text(encoding="utf-8")), {"a": 2})
        self.assertEqual([p.name for p in self.root.iterdir()], ["slots.json"])

    def test_write_fails_when_the_file_never_closes(self):
        # The retry is bounded: a handle that never closes is still an error, and
        # it leaves neither a half-written target nor a temp file behind.
        with (
            patch.object(worker_state, "REPLACE_RETRY_ATTEMPTS", 3),
            patch.object(worker_state, "REPLACE_RETRY_SECONDS", 0),
            patch.object(worker_state.os, "replace", side_effect=PermissionError(13, "Access is denied")),
        ):
            with self.assertRaises(PermissionError):
                worker_state.atomic_write_json(self.claims, {"a": 1})

        self.assertFalse(self.claims.exists())
        self.assertEqual(list(self.root.iterdir()), [])

    @unittest.skipUnless(sys.platform == "win32", "only Windows holds a rename back")
    def test_write_succeeds_while_a_reader_holds_the_file_open(self):
        # The real shape of #3079: a reader opens the file, reads it and closes it.
        # On Windows that handle blocks the rename, so the write waits it out.
        # The reader closes only after a rename has been blocked, so the test cannot
        # pass without exercising the retry. A handle held for the whole call is a
        # different case and still raises (test_write_fails_when_the_file_never_closes).
        worker_state.atomic_write_json(self.claims, {"a": 1})
        blocked = threading.Event()
        reading = threading.Event()
        reader_problems: list[str] = []
        real_replace = os.replace

        def replace_reporting_the_block(src, dst):
            try:
                real_replace(src, dst)
            except PermissionError:
                blocked.set()
                raise

        def read_once():
            try:
                with self.claims.open("rb") as handle:
                    reading.set()
                    json.load(handle)  # a partial file would raise here
                    # Close only after a rename has been blocked, so a passing write
                    # proves the retry waited for this reader.
                    if not blocked.wait(READER_HOLD_TIMEOUT_SECONDS):
                        reader_problems.append("no rename was blocked while the file was open")
            except BaseException as e:  # reported by the assertions below
                reader_problems.append(repr(e))

        reader = threading.Thread(target=read_once)
        reader.start()
        try:
            self.assertTrue(reading.wait(5), "the reader never opened the file")
            with patch.object(worker_state.os, "replace", replace_reporting_the_block):
                worker_state.atomic_write_json(self.claims, {"a": 2})
        finally:
            reader.join()

        self.assertEqual(reader_problems, [])
        self.assertTrue(blocked.is_set(), "the write never had to wait for the reader")
        self.assertEqual(json.loads(self.claims.read_text(encoding="utf-8")), {"a": 2})

    def test_read_json_tolerates_utf8_bom(self):
        payload = {"scheduler": {"kind": "scheduled_task", "id": "abc"}, "skipped": {"2390": "blocked"}}
        self.claims.write_bytes(b"\xef\xbb\xbf" + json.dumps(payload).encode("utf-8"))
        self.assertEqual(worker_state.read_json(self.claims), payload)

    def test_read_json_raises_on_corrupt_existing_file(self):
        # #2612: an existing file we cannot parse must raise, not return {} —
        # otherwise the next save silently wipes it.
        self.claims.write_text('{"current": "pr:1", broken', encoding="utf-8")
        with self.assertRaises(worker_state.StateFileCorrupt):
            worker_state.read_json(self.claims)

    def test_read_json_raises_on_non_object_json(self):
        self.claims.write_text("[1, 2]", encoding="utf-8")
        with self.assertRaises(worker_state.StateFileCorrupt):
            worker_state.read_json(self.claims)

    def test_read_json_missing_file_is_empty(self):
        self.assertEqual(worker_state.read_json(self.claims), {})

    def test_leftover_lock_file_does_not_block_claims(self):
        # A kernel lock has no stale state: a crashed writer's file is harmless.
        self.claims.with_name("claims.json.lock").write_text("")
        self.hold("worker")
        self.assertIsNone(worker_claims.claim("worker", "issue:1", self.claims, token="tick-token"))


class SlotTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name)
        self.slots = self.root / "slots.json"
        env = patch.dict(os.environ, {"LOOP_STATE_DIR": str(self.root)})
        env.start()
        self.addCleanup(env.stop)

    def acquire(self, owner, token="t", requested=None):
        return worker_slots.acquire_slot(owner, token, requested, path=self.slots)

    def test_explicit_name_is_respected(self):
        owner = Owner("session:a", "session", os.getpid(), None, True)
        self.assertEqual(self.acquire(owner, requested="worker-3"), "worker-3")
        self.assertEqual(worker_slots.load_records(self.slots)["worker-3"]["pid"], os.getpid())

    def test_release_needs_the_token(self):
        self.acquire(Owner("anon:a", "anon"))
        self.assertFalse(worker_slots.release_lease("worker", "other", self.slots))
        self.assertTrue(worker_slots.release_lease("worker", "t", self.slots))
        self.assertEqual(worker_slots.load_records(self.slots), {})

    def test_dead_holder_frees_slot(self):
        self.acquire(Owner("session:dead", "session", 9999999, None, True))
        self.assertEqual(self.acquire(Owner("anon:b", "anon"), "u"), "worker")

    def test_live_session_process_keeps_slot(self):
        self.acquire(Owner("session:a", "session", os.getpid(), None, True))
        self.assertEqual(self.acquire(Owner("anon:b", "anon"), "u"), "worker-2")

    def test_app_process_can_hold_two_slots(self):
        app = Owner("app:7:s", "app", os.getpid(), None, False)
        self.assertEqual(self.acquire(app, "a"), "worker")
        self.assertEqual(self.acquire(app, "b"), "worker-2")

    def test_anonymous_record_has_no_pid_field(self):
        self.acquire(Owner("anon:a", "anon"))
        self.assertNotIn("pid", worker_slots.load_records(self.slots)["worker"])

    def test_durable_fields_survive_release(self):
        # #3135: claims and `current` live in the same record as the lease and
        # stay behind when the lease ends — that is how the next tick resumes.
        self.acquire(Owner("session:a", "session", os.getpid(), None, True))
        worker_claims.claim("worker", "issue:1", self.slots, token="t")
        worker_slots.set_current("worker", {"ref": "issue:1"}, self.slots)
        self.assertTrue(worker_slots.release_lease("worker", "t", self.slots))
        record = worker_slots.load_records(self.slots)["worker"]
        self.assertNotIn("token", record)
        self.assertIn("issue:1", record["claims"])
        self.assertEqual(record["current"], {"ref": "issue:1"})

    def test_corrupt_record_file_raises_and_is_never_rewritten(self):
        # #2612/#3135: one file means corruption is loud, not silent. A corrupt
        # slots.json raises and stays byte-for-byte until a human looks at it.
        self.slots.write_text("{broken", encoding="utf-8")
        with self.assertRaises(worker_state.StateFileCorrupt):
            self.acquire(Owner("anon:a", "anon"))
        self.assertEqual(self.slots.read_text(encoding="utf-8"), "{broken")


class HolderResolutionTest(unittest.TestCase):
    def resolve(self, chain, start):
        with patch.object(worker_state, "_process_info_lookup", chain.get), patch("os.getppid", return_value=start), \
                patch.dict(os.environ):
            os.environ.pop("WORKER_LOOP_HOLDER_PID", None)
            return worker_state.resolve_holder()

    def test_libragent_is_an_app_holder(self):
        chain = {
            501: worker_state.ProcessInfo("python3", ["python3", "tick_gate.py", "--lock"], 502),
            502: worker_state.ProcessInfo("bash", ["bash", "-c", "python3 tick_gate.py --lock"], 19679),
            19679: worker_state.ProcessInfo("libragent", ["./src-tauri/target/release/libragent"], 1),
        }
        self.assertEqual(self.resolve(chain, 501), (19679, "app"))

    def test_claude_code_is_a_session_holder(self):
        chain = {
            7061: worker_state.ProcessInfo("bash", ["/bin/bash", "-c", "source snapshot"], 5396),
            5396: worker_state.ProcessInfo("claude", ["claude"], 4995),
            4995: worker_state.ProcessInfo("bash", ["bash"], 1),
        }
        self.assertEqual(self.resolve(chain, 7061), (5396, "session"))

    def test_npm_claude_code_is_a_session_holder(self):
        chain = {
            10: worker_state.ProcessInfo("bash", ["bash", "-c", "x"], 11),
            11: worker_state.ProcessInfo("node", ["node", "/usr/local/bin/claude"], 1),
        }
        self.assertEqual(self.resolve(chain, 10), (11, "session"))

    def test_windows_image_names_carry_no_command_line(self):
        chain = {
            30: worker_state.ProcessInfo("python.exe", [], 31),
            31: worker_state.ProcessInfo("bash.exe", [], 32),
            32: worker_state.ProcessInfo("claude.exe", [], 33),
            33: worker_state.ProcessInfo("pwsh.exe", [], 1),
        }
        self.assertEqual(self.resolve(chain, 30), (32, "session"))
        chain[32] = worker_state.ProcessInfo("LibrAgent.exe", [], 33)
        self.assertEqual(self.resolve(chain, 30), (32, "app"))

    def test_cursor_agent_has_no_holder(self):
        chain = {
            601: worker_state.ProcessInfo("python3", ["python3", "tick_gate.py"], 602),
            602: worker_state.ProcessInfo("node", ["/x/cursor-agent/node", "run", "shell"], 603),
            603: worker_state.ProcessInfo("node", ["node", "cursor-agent"], 1),
        }
        self.assertEqual(self.resolve(chain, 601), (None, None))

    def test_session_id_wins_and_survives_processes(self):
        with patch.object(worker_state, "_process_info_lookup", lambda pid: None), \
                patch.dict(os.environ, {"WORKER_LOOP_SESSION_ID": "abc"}):
            first = worker_state.resolve_owner()
            second = worker_state.resolve_owner()
        self.assertEqual((first.id, first.scope), ("session:abc", "session"))
        self.assertEqual(first.id, second.id)

    def test_without_identity_each_owner_is_unique(self):
        with patch.object(worker_state, "_process_info_lookup", lambda pid: None), patch.dict(os.environ):
            for name in ("WORKER_LOOP_SESSION_ID", "CLAUDE_CODE_SESSION_ID", "WORKER_LOOP_HOLDER_PID"):
                os.environ.pop(name, None)
            self.assertEqual(worker_state.resolve_owner().scope, "anon")
            self.assertNotEqual(worker_state.resolve_owner().id, worker_state.resolve_owner().id)

    def test_macos_process_info_comes_from_ps(self):
        values = {"comm": "/usr/local/bin/claude", "ppid": "42", "args": "claude --flag"}
        with patch.object(worker_state.sys, "platform", "darwin"), \
                patch.object(worker_state, "Path", side_effect=lambda p: type("P", (), {"exists": lambda self: False})()), \
                patch.object(worker_state, "_ps", side_effect=lambda pid, field: values[field]):
            info = worker_state._process_info(7)
        self.assertEqual((info.comm, info.ppid, info.cmdline), (values["comm"], 42, ["claude", "--flag"]))


class WindowsProbeTest(unittest.TestCase):
    def test_open_process_error_distinguishes_dead_from_denied(self):
        import ctypes

        for code, expect_alive in ((87, False), (5, True)):
            with self.subTest(last_error=code):
                kernel32 = MagicMock()
                kernel32.OpenProcess.return_value = 0
                # create=True: these attributes exist only on Windows.
                with patch.object(ctypes, "WinDLL", return_value=kernel32, create=True), patch.object(
                    ctypes, "get_last_error", return_value=code, create=True
                ):
                    self.assertEqual(worker_state._win_pid_alive(4242), expect_alive)
                kernel32.OpenProcess.assert_called_once()
                kernel32.GetExitCodeProcess.assert_not_called()
                kernel32.CloseHandle.assert_not_called()

    @unittest.skipUnless(sys.platform == "win32", "needs the Windows process snapshot")
    def test_process_info_reads_name_and_parent_of_a_running_process(self):
        info = worker_state._process_info(os.getpid())
        self.assertEqual(info.ppid, os.getppid())
        self.assertEqual(worker_state._comm_base(info.comm), Path(sys.executable).stem.lower())
        self.assertIsNone(worker_state._process_info(0x7FFFFFF0))

    @unittest.skipUnless(sys.platform == "win32", "needs Windows processes")
    def test_a_tick_under_a_claude_process_is_bound_to_that_session(self):
        with tempfile.TemporaryDirectory() as tmp:
            claude = Path(tmp) / "claude.exe"
            shutil.copy(Path(os.environ["SystemRoot"]) / "System32" / "cmd.exe", claude)
            code = "import json, worker_state; print(json.dumps(worker_state.resolve_holder()))"
            env = {k: v for k, v in os.environ.items() if k != "WORKER_LOOP_HOLDER_PID"}
            proc = subprocess.Popen(
                [str(claude), "/c", sys.executable, "-c", code],
                cwd=Path(__file__).parent, env=env, stdout=subprocess.PIPE, text=True,
            )
            out, _ = proc.communicate(timeout=30)
        self.assertEqual(json.loads(out), [proc.pid, "session"])

    def test_own_start_time_is_readable_and_stable(self):
        start = worker_state._pid_start(os.getpid())
        self.assertTrue(start)
        self.assertEqual(worker_state._pid_start(os.getpid()), start)

    @unittest.skipUnless(sys.platform == "win32", "needs Windows' 100ns creation times")
    def test_windows_start_time_differs_between_processes(self):
        child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        try:
            start = worker_state._pid_start(child.pid)
            self.assertTrue(start)
            self.assertNotEqual(start, worker_state._pid_start(os.getpid()))
        finally:
            child.kill()
            child.wait()


class StateRootTest(unittest.TestCase):
    """Default state dir lives in the main checkout and absorbs the old one (#2793)."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        base = Path(self._tmp.name).resolve()
        self.repo = base / "repo"
        self.repo.mkdir()
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True)
        self.legacy = base / "repo.worktrees" / ".worker-loop"
        env = {k: v for k, v in os.environ.items() if k != "LOOP_STATE_DIR"}
        patcher = patch.dict(os.environ, env, clear=True)
        patcher.start()
        self.addCleanup(patcher.stop)
        self._cwd = os.getcwd()
        os.chdir(self.repo)
        self.addCleanup(os.chdir, self._cwd)

    def seed_legacy(self):
        (self.legacy / "worker").mkdir(parents=True)
        (self.legacy / "worker-2").mkdir(parents=True)
        (self.legacy / "claims.json").write_text('{"issue:1": {"worker": "worker"}}')
        # The claim has `current` work: after migration it counts even though the
        # old lease is gone (#3135 read-time filter).
        (self.legacy / "worker" / "state.json").write_text('{"current": {"ref": "issue:1"}}')
        (self.legacy / "worker-2" / "state.json").write_text('{"current": null}')
        (self.legacy / "claims.json.lock").write_text("")
        (self.legacy / "worker-2" / "tick.lock.guard").write_text("")

    def test_default_is_inside_the_main_checkout(self):
        self.assertEqual(worker_state.state_root(), self.repo / ".worker-loop")

    def test_repo_ignores_the_state_dir(self):
        gitignore = Path(__file__).resolve().parents[4] / ".gitignore"
        lines = gitignore.read_text(encoding="utf-8").splitlines()
        self.assertIn("/.worker-loop/", lines)
        self.assertIn("/.worker-loop.migrating-*/", lines)

    def test_env_override_wins_and_skips_migration(self):
        self.seed_legacy()
        other = Path(self._tmp.name) / "elsewhere"
        with patch.dict(os.environ, {"LOOP_STATE_DIR": str(other)}):
            self.assertEqual(worker_state.state_root(), other)
        self.assertFalse((self.repo / ".worker-loop").exists())

    def test_legacy_state_is_copied_once_and_kept(self):
        self.seed_legacy()
        root = worker_state.state_root()
        self.assertEqual(json.loads((root / "claims.json").read_text()), {"issue:1": {"worker": "worker"}})
        self.assertTrue((root / "worker-2" / "state.json").exists())
        self.assertFalse((root / "claims.json.lock").exists())
        self.assertFalse((root / "worker-2" / "tick.lock.guard").exists())
        self.assertTrue((self.legacy / "claims.json").exists())
        self.assertEqual([p.name for p in self.repo.glob(".worker-loop*")], [".worker-loop"])
        # Later changes to the old dir are not re-imported.
        (self.legacy / "claims.json").write_text("{}")
        worker_state.state_root()
        self.assertIn("issue:1", worker_claims.load_claims())

    def test_deleted_new_dir_is_not_migrated_again(self):
        self.seed_legacy()
        root = worker_state.state_root()
        shutil.rmtree(root)  # e.g. `git clean -fdx`
        self.assertEqual(worker_state.state_root(), root)
        self.assertFalse(root.exists())
        self.assertTrue((self.legacy / "claims.json").exists())

    def test_no_legacy_dir_creates_nothing(self):
        worker_state.state_root()
        self.assertFalse((self.repo / ".worker-loop").exists())


class MigrationSafetyTest(unittest.TestCase):
    """#3135 G1.4: migration reads and validates every legacy file first,
    writes only after that, and keeps a corrupt file instead of deleting it."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.root = Path(self._tmp.name).resolve()
        self._env = patch.dict(os.environ, {"LOOP_STATE_DIR": str(self.root)})
        self._env.start()
        self.addCleanup(self._env.stop)

    def seed_legacy(self):
        (self.root / "worker").mkdir()
        (self.root / "worker" / "state.json").write_text(
            json.dumps({"current": {"ref": "issue:1"}})
        )
        (self.root / "worker" / "tick.lock").write_text(json.dumps({"token": "t"}))
        (self.root / "claims.json").write_text(json.dumps({"issue:1": {"worker": "worker", "at": 0}}))

    def test_corrupt_tick_lock_refuses_migration_and_keeps_the_file(self):
        self.seed_legacy()
        (self.root / "worker" / "tick.lock").write_text("{corrupt")
        with self.assertRaises(worker_state.StateFileCorrupt):
            worker_slots.load_records()
        self.assertTrue((self.root / "worker" / "tick.lock").is_file(),
                        "a corrupt tick.lock must survive for the operator")
        self.assertFalse((self.root / "slots.json").exists())
        self.assertTrue((self.root / "worker" / "state.json").is_file())

    def test_corrupt_late_state_file_writes_nothing(self):
        self.seed_legacy()
        (self.root / "worker-2").mkdir()
        (self.root / "worker-2" / "state.json").write_text("{corrupt")
        with self.assertRaises(worker_state.StateFileCorrupt):
            worker_slots.load_records()
        self.assertFalse((self.root / "shared.json").exists(),
                         "no shared.json write before every legacy file validated")
        self.assertFalse((self.root / "slots.json").exists())


if __name__ == "__main__":
    unittest.main()
