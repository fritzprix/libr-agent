"""Windows-only launcher smoke tests for the isolated bench instance (#3114).

These run the real ``win_process`` ctypes path against a stub "app" process, so
they exercise exactly what failed on Windows 11: job assignment from a handle
the launcher opens itself (``Popen`` has no ``.handle``), the
``GetProcessTimes`` creation stamp (NULL out-parameters used to raise an access
violation), and a start/stop cycle that must leave ``~/.libragent`` untouched
because ``USERPROFILE``/``HOME`` stay real.

Skipped on every other OS; wired into CI on the ``windows-latest`` matrix leg.
"""

from __future__ import annotations

import subprocess
import sys
import time
from pathlib import Path

import pytest

pytestmark = pytest.mark.skipif(sys.platform != "win32", reason="Windows-only launcher smoke")

from benchmarks.harbor import isolated_instance
from benchmarks.harbor.isolated_instance import (
    InstanceLayout,
    _spawn_app,
    _stop_windows,
    instance_running,
    libragent_home_fingerprint,
    read_instance_meta,
)

# Stub "app": records the PID of a background child (the sidecar stand-in) and
# then sleeps. The child inherits the launch job, so stopping the instance must
# kill both processes.
_STUB_APP = """
import subprocess, sys, time
child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"])
with open(sys.argv[1], "w", encoding="utf-8") as f:
    f.write(str(child.pid))
time.sleep(600)
"""


def _wait_until(predicate, timeout_sec: float) -> bool:
    deadline = time.monotonic() + timeout_sec
    while time.monotonic() < deadline:
        if predicate():
            return True
        time.sleep(0.1)
    return False


def test_process_creation_time_real_process() -> None:
    """#3114 regression: GetProcessTimes must not crash on NULL out-parameters."""
    proc = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
    try:
        created = isolated_instance.win_process.process_creation_time(proc.pid)
        assert isinstance(created, int)
        assert created > 0
        # A live PID that is not ours still reads, and never raises.
        assert isolated_instance.win_process.process_creation_time(0xFFFFFFFF) is None
    finally:
        proc.kill()
        proc.wait(timeout=10)


def test_spawn_and_stop_cycle(tmp_path: Path) -> None:
    """Start and stop an isolated instance: manifest, job tree kill, real home."""
    layout = InstanceLayout(tmp_path / "bench")
    layout.root.mkdir(parents=True)
    child_file = tmp_path / "child_pid"
    env = isolated_instance.instance_env(layout, base={})

    before = libragent_home_fingerprint()
    process = _spawn_app(layout, [sys.executable, "-c", _STUB_APP, str(child_file)], env)
    job_name = ""
    try:
        layout.pid_file.write_text(str(process.pid), encoding="utf-8")
        assert _wait_until(child_file.exists, 15.0), "stub app did not record its child"
        child_pid = int(child_file.read_text(encoding="utf-8"))

        meta = read_instance_meta(layout)
        assert meta is not None
        assert meta["pid"] == process.pid
        assert isinstance(meta["created"], int) and meta["created"] > 0
        assert isinstance(meta["job"], str) and meta["job"].startswith("Local\\libragent-bench-")
        job_name = str(meta["job"])
        assert instance_running(layout) is True
        assert isolated_instance.win_process.pid_alive(child_pid)

        _stop_windows(layout, grace_sec=0.0)

        assert _wait_until(
            lambda: not isolated_instance.win_process.pid_alive(child_pid), 15.0
        ), f"child {child_pid} survived the job termination"
        process.wait(timeout=10)
        assert instance_running(layout) is False
        assert not layout.pid_file.exists()
        assert not layout.instance_meta.exists()
    finally:
        # Belt and braces: never leave the stub tree running if an assert failed.
        if job_name:
            isolated_instance.win_process.terminate_job_by_name(job_name)
        if process.poll() is None:
            process.kill()

    # USERPROFILE/HOME stayed real, and the cycle wrote nothing to ~/.libragent.
    assert libragent_home_fingerprint() == before


def test_libragent_home_fingerprint_detects_writes(tmp_path: Path) -> None:
    """The before/after guard must notice a new file, a changed size, and a new mtime."""
    assert libragent_home_fingerprint(tmp_path) == (0, 0, 0)
    target = tmp_path / ".libragent"
    target.mkdir()
    assert libragent_home_fingerprint(target) == (0, 0, 0)
    (target / "a.txt").write_text("hi", encoding="utf-8")
    first = libragent_home_fingerprint(target)
    assert first[0] == 1 and first[1] == 2 and first[2] > 0
    (target / "a.txt").write_text("hi!", encoding="utf-8")
    assert libragent_home_fingerprint(target)[1] == 3
