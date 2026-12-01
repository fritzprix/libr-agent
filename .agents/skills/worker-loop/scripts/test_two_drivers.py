#!/usr/bin/env python3
"""Two-driver reproduction (#3135): a driver whose lease expired can do nothing.

Every driver command is a separate process running the real scripts against one
temporary `LOOP_STATE_DIR`. Only the GitHub lookup is replaced, by a fake `gh`
first on `PATH` that reports one open work item and empty lists for the rest.
"""
import json
import os
import subprocess
import sys
import unittest
import venv
from pathlib import Path

import lease_heartbeat
import tick_gate
import worker_slots
import worker_state
from concurrency_case import SCRIPTS, StateDirCase

# The one open work item: an `approved` issue. Every other lookup is empty.
FAKE_GH = '''
import json
import sys


def answer(args):
    if args[:2] == ["api", "user"]:
        return "driver\\n"
    if args[:2] == ["issue", "list"]:
        return json.dumps([{
            # No driver claims it, so every `--lock` finds work.
            "number": 100, "title": "work", "body": "", "labels": [{"name": "approved"}],
            "assignees": [], "url": "https://example.invalid/100", "updatedAt": "2026-01-01T00:00:00Z",
        }])
    return "[]"


sys.stdout.write(answer(sys.argv[1:] if ARGS is None else ARGS))
sys.stdout.flush()
'''


def install_fake_gh(root: Path) -> Path:
    """Create an executable `gh` and return the directory to put first on PATH.

    Windows resolves a bare `gh` only to `gh.exe`, so there it is a virtual
    environment's interpreter under that name, answering at startup.
    """
    if sys.platform != "win32":
        bin_dir = root / "fakegh"
        bin_dir.mkdir()
        gh = bin_dir / "gh"
        gh.write_text(f"#!{sys.executable}\nARGS = None\n{FAKE_GH}")
        gh.chmod(0o755)
        return bin_dir
    env_dir = root / "fakegh"
    venv.create(env_dir, with_pip=False)
    bin_dir = env_dir / "Scripts"
    (bin_dir / "gh.exe").write_bytes((bin_dir / "python.exe").read_bytes())
    site = env_dir / "Lib" / "site-packages"
    # `sys.orig_argv` holds gh's arguments before the interpreter reads them.
    (site / "fake_gh.py").write_text(
        "import os, sys\n"
        "if os.path.basename(sys.executable).lower() == 'gh.exe':\n"
        "    ARGS = sys.orig_argv[1:]\n"
        + "".join(f"    {line}\n" for line in FAKE_GH.splitlines())
        + "    os._exit(0)\n"
    )
    (site / "fake_gh.pth").write_text("import fake_gh\n")
    return bin_dir


class TwoDriverTest(StateDirCase):
    def setUp(self):
        super().setUp()
        bin_dir = install_fake_gh(self.root)
        self.env = {
            **os.environ,
            "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        self.heartbeats = []

    def run_script(self, script, *args):
        result = subprocess.run(
            [sys.executable, str(SCRIPTS / script), *args],
            capture_output=True, text=True, env=self.env, timeout=120,
        )
        return result.returncode, result.stdout + result.stderr

    def lock(self, *args):
        code, out = self.run_script("tick_gate.py", "--lock", *args)
        self.assertEqual(code, tick_gate.EXIT_RUN, out)
        printed = dict(line.split(" ", 1) for line in out.splitlines() if line.startswith(("WORKER ", "TOKEN ")))
        worker, token = printed["WORKER"], printed["TOKEN"]
        self.heartbeats.append(lease_heartbeat.heartbeat(worker, token))
        return worker, token

    def state(self, command, worker, token, ref=None):
        args = [command, "--worker", worker]
        if token:
            args += ["--token", token]
        if ref:
            args += ["--ref", ref]
        return self.run_script("worker_state.py", *args)

    def claims(self):
        code, out = self.run_script("worker_state.py", "list")
        self.assertEqual(code, 0, out)
        return {ref: entry["worker"] for ref, entry in json.loads(out).items()}

    def assert_code(self, result, expected):
        code, out = result
        self.assertEqual(code, expected, out)
        return out

    def test_expired_driver_cannot_act_beside_the_new_owners(self):
        lost = worker_state.EXIT_LEASE_LOST
        # 1. A locks, claims two items, and starts one.
        a, a_token = self.lock("--worker", "worker")
        for ref in ("issue:1", "issue:2"):
            self.assert_code(self.state("claim", a, a_token, ref), 0)
        self.assert_code(self.state("set-current", a, a_token, "issue:1"), 0)

        # 2. A stalls: its heartbeat stops and its lease expires.
        self.assertTrue(lease_heartbeat.stop(a, a_token))
        self.age(a, worker_state.LEASE_TTL_SECONDS + 60)

        # 3. B takes an item A held without `current`.
        b, b_token = self.lock("--worker", "worker-2")
        self.assertIn("CLAIMED", self.assert_code(self.state("claim", b, b_token, "issue:2"), 0))

        # 4. A wakes up with its old token.
        marker = self.root / "ran"
        self.assert_code(self.run_script("tick_gate.py", "--worker", a, "--token", a_token, "--renew"), lost)
        self.assert_code(self.run_script(
            "lease_run.py", "--worker", a, "--token", a_token, "--",
            sys.executable, "-c", f"open({str(marker)!r}, 'w')",
        ), lost)
        self.assertFalse(marker.exists())
        self.assert_code(self.state("claim", a, a_token, "issue:3"), lost)
        self.assertFalse(worker_slots.is_live(a))

        # 5. C gets A's slot with its unfinished work.
        c, c_token = self.lock()
        self.assertEqual(c, a)
        self.assertEqual(worker_slots.get_current(c), {"ref": "issue:1", "branch": None})
        expected = {"issue:1": c, "issue:2": b}
        self.assertEqual(self.claims(), expected)

        # 6. A cannot change C's record, with or without its token.
        for command, ref in (("release", "issue:1"), ("claim", "issue:4")):
            self.assert_code(self.state(command, a, a_token, ref), lost)
            self.assertIn("REFUSED", self.assert_code(self.state(command, a, None, ref), 2))
        self.assertEqual(self.claims(), expected)

        # 7. One worker per item.
        self.assertIn(f"HELD by {c}", self.assert_code(self.state("claim", b, b_token, "issue:1"), 1))

        # 8. Unlocking leaves no heartbeat behind.
        for worker, token in ((b, b_token), (c, c_token)):
            self.assert_code(self.run_script("tick_gate.py", "--worker", worker, "--token", token, "--unlock"), 0)
        for pid, start in self.heartbeats:
            self.assertTrue(pid)
            self.assertFalse(lease_heartbeat._is_the_heartbeat(pid, start), f"heartbeat {pid} is alive")


if __name__ == "__main__":
    unittest.main()
