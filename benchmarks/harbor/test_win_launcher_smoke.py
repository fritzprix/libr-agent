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
    read_instance_meta,
    reclaim_windows_instance,
)
from benchmarks.harbor.win_profile import (
    APP_IDENTIFIER,
    dir_fingerprint,
    real_profile_libragent_fingerprint,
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


def _job_gone(job_name: str) -> bool:
    handle = isolated_instance.win_process.open_job(job_name)
    if handle is None:
        return True
    isolated_instance.win_process.close_handle(handle)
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
    # Disposable stand-in for the unredirected profile (same role as a CI runner
    # home). Fingerprint this tree — not the live developer %APPDATA% — so a full
    # triple compare is stable: equality detects launcher writes, renames, and
    # log rotation. On a live host the installed app may churn Roaming/Local on
    # its own; attribute those mismatches only when the profile is disposable.
    real_home = tmp_path / "host-profile"
    roaming = real_home / "AppData" / "Roaming"
    local = real_home / "AppData" / "Local"
    (roaming / APP_IDENTIFIER).mkdir(parents=True)
    (local / APP_IDENTIFIER).mkdir(parents=True)
    (real_home / ".libragent").mkdir()
    host_env = {
        "USERPROFILE": str(real_home),
        "HOME": str(real_home),
        "APPDATA": str(roaming),
        "LOCALAPPDATA": str(local),
    }
    before = real_profile_libragent_fingerprint(host_env)
    env = isolated_instance.instance_env(layout, base=dict(host_env))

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

        after = real_profile_libragent_fingerprint(host_env)
        assert after == before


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


def test_real_profile_fingerprint_detects_writes_and_renames(tmp_path: Path) -> None:
    """Full fingerprint notices new files, in-place writes, and renames in all three trees."""
    home = tmp_path / "real-home"
    roaming = home / "AppData" / "Roaming"
    local = home / "AppData" / "Local"
    dot = home / ".libragent"
    roam_app = roaming / APP_IDENTIFIER
    local_app = local / APP_IDENTIFIER
    for path in (dot, roam_app, local_app):
        path.mkdir(parents=True)
    env = {
        "USERPROFILE": str(home),
        "HOME": str(home),
        "APPDATA": str(roaming),
        "LOCALAPPDATA": str(local),
    }
    assert real_profile_libragent_fingerprint(env) == {
        "dot_libragent": (0, 0, 0),
        "roaming": (0, 0, 0),
        "local": (0, 0, 0),
    }

    (dot / "a.txt").write_text("hi", encoding="utf-8")
    (roam_app / "r.log").write_text("bb", encoding="utf-8")
    (local_app / "l.db").write_text("ccc", encoding="utf-8")
    baseline = real_profile_libragent_fingerprint(env)
    assert baseline["dot_libragent"][0] == 1 and baseline["dot_libragent"][1] == 2
    assert baseline["roaming"][0] == 1 and baseline["roaming"][1] == 2
    assert baseline["local"][0] == 1 and baseline["local"][1] == 3

    # In-place write: file count stays 1, bytes/mtime must move.
    (roam_app / "r.log").write_text("bbbb", encoding="utf-8")
    after_write = real_profile_libragent_fingerprint(env)
    assert after_write["roaming"] != baseline["roaming"]
    assert after_write["roaming"][0] == baseline["roaming"][0]

    # Rename / log rotation: same bytes possible, path set changes the triple.
    (roam_app / "r.log").rename(roam_app / "r.log.1")
    (roam_app / "r.log").write_text("new", encoding="utf-8")
    after_rename = real_profile_libragent_fingerprint(env)
    assert after_rename["roaming"] != after_write["roaming"]
    assert after_rename["roaming"][0] == 2

    # Shared helper also fingerprints a bare tree (covers former libragent_home_fingerprint).
    alone = dir_fingerprint(dot)
    assert alone == baseline["dot_libragent"]


def test_respawn_without_stop_reclaims_stale_job(tmp_path: Path) -> None:
    """Root exits; relaunch without stop must kill the old holder/orphan (#3126 G2.1)."""
    layout = InstanceLayout(tmp_path / "bench")
    layout.root.mkdir(parents=True)
    child_file = tmp_path / "child_pid"
    env = isolated_instance.instance_env(layout, base={})

    first = _spawn_app(
        layout, [sys.executable, "-c", _STUB_ROOT_EXITS_FIRST, str(child_file)], env
    )
    old_job = ""
    second = None
    second_job = ""
    try:
        layout.pid_file.write_text(str(first.pid), encoding="utf-8")
        assert _wait_until(child_file.exists, 15.0), "stub did not record child pid"
        child_pid = int(child_file.read_text(encoding="utf-8"))
        assert _wait_until(lambda: first.poll() is not None, 15.0), "root did not exit"
        assert isolated_instance.win_process.pid_alive(child_pid), "child died with root"

        meta = read_instance_meta(layout)
        assert meta is not None
        old_job = str(meta["job"])
        probe = isolated_instance.win_process.open_job(old_job)
        assert probe is not None, f"job {old_job!r} not openable after root exit"
        isolated_instance.win_process.close_handle(probe)

        # Simulate `_start` reclaim before a second spawn (no stop in between).
        reclaimed = reclaim_windows_instance(layout)
        assert reclaimed == old_job
        assert _wait_until(
            lambda: not isolated_instance.win_process.pid_alive(child_pid), 15.0
        ), f"orphan child {child_pid} survived reclaim"
        assert _wait_until(lambda: _job_gone(old_job), 15.0), (
            f"stale job {old_job!r} remained openable after reclaim"
        )
        assert read_instance_meta(layout) is None

        second = _spawn_app(
            layout, [sys.executable, "-c", _STUB_APP, str(tmp_path / "child2")], env
        )
        layout.pid_file.write_text(str(second.pid), encoding="utf-8")
        second_meta = read_instance_meta(layout)
        assert second_meta is not None
        second_job = str(second_meta["job"])
        assert second_job != old_job
        assert isolated_instance.win_process.open_job(second_job) is not None
    finally:
        if second_job:
            isolated_instance.win_process.terminate_job_by_name(second_job)
        if old_job:
            isolated_instance.win_process.terminate_job_by_name(old_job)
        if second is not None and second.poll() is None:
            second.kill()
        if first.poll() is None:
            first.kill()
        if child_file.exists():
            orphan = int(child_file.read_text(encoding="utf-8"))
            if isolated_instance.win_process.pid_alive(orphan):
                subprocess.run(
                    ["taskkill", "/F", "/PID", str(orphan)],
                    capture_output=True,
                    check=False,
                )
