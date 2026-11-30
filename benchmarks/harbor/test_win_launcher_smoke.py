"""Windows-only launcher smoke tests for the isolated bench instance (#3114).

These run the real ``win_process`` ctypes path against a stub "app" process, so
they exercise exactly what failed on Windows 11: job assignment from a handle
the launcher opens itself (``Popen`` has no ``.handle``), the
``GetProcessTimes`` creation stamp (NULL out-parameters used to raise an access
violation), a named-job holder so ``open_job`` stays possible after spawn
(#3126 G1.3), and a start/stop cycle that must leave the *real* host
LibrAgent profile trees untouched while ``USERPROFILE``/``HOME`` redirect into
the run dir (#3114 amended criterion 3).

Skipped on every other OS; wired into CI on the ``windows-latest`` matrix leg.
"""

from __future__ import annotations

import os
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
    real_profile_libragent_fingerprint,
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

# Root exits immediately after spawning a long-lived child and writing its PID.
# Without an openable named job, stop falls back to taskkill on the (dead) root
# and the orphan survives; with the job holder, stop kills the child via the job.
_STUB_ROOT_EXITS_FIRST = """
import subprocess, sys, time
child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"])
with open(sys.argv[1], "w", encoding="utf-8") as f:
    f.write(str(child.pid))
# Exit the root; the child (and job holder) remain.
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
    """Start and stop an isolated instance: manifest, openable job, real-profile guard."""
    layout = InstanceLayout(tmp_path / "bench")
    layout.root.mkdir(parents=True)
    child_file = tmp_path / "child_pid"
    # Fingerprint the host profile *before* instance_env redirects USERPROFILE.
    host_env = {
        key: value
        for key, value in os.environ.items()
        if key in {"USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA"}
    }
    before = real_profile_libragent_fingerprint(host_env)
    env = isolated_instance.instance_env(layout, base={})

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
        # G1.3: the job name must stay openable after the launcher closes its handle.
        job_handle = isolated_instance.win_process.open_job(job_name)
        assert job_handle is not None, f"job {job_name!r} not openable after spawn"
        isolated_instance.win_process.close_handle(job_handle)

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

    # Redirected profile must not grow the host LibrAgent trees. `~/.libragent`
    # is compared fully; Roaming/Local AppData may churn from the live host app
    # (mtime/bytes), so only file counts are required to stay flat.
    after = real_profile_libragent_fingerprint(host_env)
    assert after["dot_libragent"] == before["dot_libragent"]
    assert after["roaming"][0] == before["roaming"][0]
    assert after["local"][0] == before["local"][0]


def test_stop_kills_orphan_after_root_exits_first(tmp_path: Path) -> None:
    """Root exits; child remains; stop must kill the child via the openable job.

    If the job name were not held open, ``terminate_job_by_name`` would fail and
    ``_stop_windows`` would taskkill only the (already dead) root — leaving the
    orphan alive. This test fails unless the G1.3 holder keeps the job openable.
    """
    layout = InstanceLayout(tmp_path / "bench")
    layout.root.mkdir(parents=True)
    child_file = tmp_path / "child_pid"
    env = isolated_instance.instance_env(layout, base={})

    process = _spawn_app(
        layout, [sys.executable, "-c", _STUB_ROOT_EXITS_FIRST, str(child_file)], env
    )
    job_name = ""
    try:
        layout.pid_file.write_text(str(process.pid), encoding="utf-8")
        assert _wait_until(child_file.exists, 15.0), "stub did not record child pid"
        child_pid = int(child_file.read_text(encoding="utf-8"))
        assert _wait_until(lambda: process.poll() is not None, 15.0), "root did not exit"
        assert isolated_instance.win_process.pid_alive(child_pid), "child died with root"

        meta = read_instance_meta(layout)
        assert meta is not None
        job_name = str(meta["job"])
        job_handle = isolated_instance.win_process.open_job(job_name)
        assert job_handle is not None, f"job {job_name!r} not openable after root exit"
        isolated_instance.win_process.close_handle(job_handle)

        _stop_windows(layout, grace_sec=0.0)

        assert _wait_until(
            lambda: not isolated_instance.win_process.pid_alive(child_pid), 15.0
        ), (
            f"orphan child {child_pid} survived stop — job kill likely fell back to "
            "taskkill on the dead root"
        )
    finally:
        if job_name:
            isolated_instance.win_process.terminate_job_by_name(job_name)
        if process.poll() is None:
            process.kill()
        # If the orphan somehow survived, kill it so the suite does not leak.
        if child_file.exists():
            orphan = int(child_file.read_text(encoding="utf-8"))
            if isolated_instance.win_process.pid_alive(orphan):
                subprocess.run(
                    ["taskkill", "/F", "/PID", str(orphan)],
                    capture_output=True,
                    check=False,
                )


def test_job_not_openable_without_holder_leaves_orphan(tmp_path: Path) -> None:
    """Control: without a holder, closing the create handle drops the name.

    Demonstrates why G1.3 is required — after the last handle closes, open_job
    fails even while a child remains in the (unnamed) job.
    """
    token = f"libragent-bench-nohold-{os.getpid()}"
    job_name = f"Local\\{token}"
    job = isolated_instance.win_process.create_job(job_name)
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"])
    handle = None
    try:
        handle = isolated_instance.win_process.open_process_for_assignment(child.pid)
        isolated_instance.win_process.assign_process(job, handle)
    finally:
        if handle is not None:
            isolated_instance.win_process.close_handle(handle)
        isolated_instance.win_process.close_handle(job)

    try:
        assert isolated_instance.win_process.open_job(job_name) is None
        assert isolated_instance.win_process.pid_alive(child.pid)
        # terminate_job_by_name cannot find the job → would force taskkill fallback.
        assert isolated_instance.win_process.terminate_job_by_name(job_name) is False
        assert isolated_instance.win_process.pid_alive(child.pid)
    finally:
        child.kill()
        child.wait(timeout=10)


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


def test_real_profile_fingerprint_covers_appdata(tmp_path: Path) -> None:
    """real_profile_libragent_fingerprint reads unredirected profile paths from env."""
    home = tmp_path / "real-home"
    roaming = home / "AppData" / "Roaming"
    local = home / "AppData" / "Local"
    (roaming / isolated_instance.APP_IDENTIFIER).mkdir(parents=True)
    (local / isolated_instance.APP_IDENTIFIER).mkdir(parents=True)
    (home / ".libragent").mkdir()
    (home / ".libragent" / "x").write_text("a", encoding="utf-8")
    (roaming / isolated_instance.APP_IDENTIFIER / "r").write_text("bb", encoding="utf-8")
    (local / isolated_instance.APP_IDENTIFIER / "l").write_text("ccc", encoding="utf-8")
    fp = real_profile_libragent_fingerprint(
        {
            "USERPROFILE": str(home),
            "HOME": str(home),
            "APPDATA": str(roaming),
            "LOCALAPPDATA": str(local),
        }
    )
    assert fp["dot_libragent"][0] == 1 and fp["dot_libragent"][1] == 1
    assert fp["roaming"][0] == 1 and fp["roaming"][1] == 2
    assert fp["local"][0] == 1 and fp["local"][1] == 3
