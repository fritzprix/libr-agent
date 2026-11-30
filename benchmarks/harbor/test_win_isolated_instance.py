"""Windows-path tests for the isolated bench instance (#2905).

These run on any OS: the Win32 primitives in win_process are stubbed, so what
gets tested is the manager's Windows logic - path isolation, the launch
manifest (PID + creation time + job token), and stop dispatch - not ctypes.
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from benchmarks.harbor import isolated_instance
from benchmarks.harbor.isolated_instance import (
    InstanceLayout,
    _job_name,
    _owns_pid,
    _stop_windows,
    _write_instance_meta,
    default_source_db,
    instance_env,
    instance_pids,
    instance_running,
    read_instance_meta,
)


@pytest.fixture
def win(monkeypatch: pytest.MonkeyPatch) -> object:
    """Pretend to be Windows with a stubbed win_process module."""
    state = {
        "alive": True,
        "created": 111,
        "terminated": [],
        "taskkill": [],
    }
    monkeypatch.setattr(isolated_instance, "IS_WINDOWS", True)
    monkeypatch.setattr(isolated_instance.win_process, "pid_alive", lambda pid: state["alive"])
    monkeypatch.setattr(
        isolated_instance.win_process,
        "process_creation_time",
        lambda pid: state["created"],
    )

    def fake_terminate(name: str) -> bool:
        state["terminated"].append(name)
        return True

    monkeypatch.setattr(isolated_instance.win_process, "terminate_job_by_name", fake_terminate)

    def fake_run(command: list[str], **kwargs: object) -> None:
        state["taskkill"].append(command)

        class _Done:
            returncode = 0

        return _Done()

    monkeypatch.setattr(isolated_instance.subprocess, "run", fake_run)
    return state


def _layout(tmp_path: Path) -> InstanceLayout:
    return InstanceLayout(tmp_path / "bench")


def _write_manifest(layout: InstanceLayout, *, pid: int, created: int, job_name: str) -> None:
    layout.root.mkdir(parents=True, exist_ok=True)
    layout.pid_file.write_text(str(pid), encoding="utf-8")
    _write_instance_meta(layout, pid=pid, created=created, job_name=job_name)


def test_default_source_db_uses_appdata_on_windows(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(isolated_instance, "IS_WINDOWS", True)
    monkeypatch.setenv("APPDATA", str(tmp_path / "Roaming"))
    db = default_source_db()
    assert db == tmp_path / "Roaming" / "com.fritzprix.libragent" / "libragent_v2.db"


def test_instance_env_redirects_windows_userprofile_home(
    tmp_path: Path, win: object
) -> None:
    """#3114 amended: USERPROFILE/HOME redirect into the run dir with AppData folders."""
    layout = _layout(tmp_path)
    layout.run_dir.mkdir(parents=True)
    base = {
        "USERPROFILE": r"C:\Users\tester",
        "HOME": r"C:\Users\tester",
        "APPDATA": r"C:\Users\tester\AppData\Roaming",
        "LOCALAPPDATA": r"C:\Users\tester\AppData\Local",
        "TEMP": r"C:\Users\tester\AppData\Local\Temp",
    }
    env = instance_env(layout, base=base)
    profile = (layout.run_dir / "user-profile").resolve()
    roaming = profile / "AppData" / "Roaming"
    local = profile / "AppData" / "Local"
    assert env["USERPROFILE"] == str(profile)
    assert env["HOME"] == str(profile)
    assert env["APPDATA"] == str(roaming)
    assert env["LOCALAPPDATA"] == str(local)
    assert roaming.is_dir() and local.is_dir()
    assert env["DOCKER_CONFIG"] == r"C:\Users\tester\.docker"
    assert env["TEMP"] == str(layout.tmp_dir.resolve())
    assert env["TMP"] == str(layout.tmp_dir.resolve())
    assert env["LIBRAGENT_DATA_DIR"] == str(layout.data_dir.resolve())
    assert env["LIBRAGENT_DB_PATH"] == str(layout.db_path.resolve())
    assert env["LIBRAGENT_PROFILE"] == "prod"


def test_instance_env_sandbox_still_redirects_home_on_windows(
    tmp_path: Path, win: object
) -> None:
    """Sandbox flag does not change the Windows USERPROFILE/HOME redirect (#3114)."""
    layout = _layout(tmp_path)
    layout.run_dir.mkdir(parents=True)
    base = {
        isolated_instance.INSTANCE_SANDBOX_ENV: "1",
        "USERPROFILE": r"C:\Users\tester",
        "HOME": r"C:\Users\tester",
    }
    env = instance_env(layout, base=base)
    profile = str((layout.run_dir / "user-profile").resolve())
    assert env["HOME"] == profile
    assert env["USERPROFILE"] == profile
    assert env["DOCKER_CONFIG"] == r"C:\Users\tester\.docker"


def test_manifest_roundtrip(tmp_path: Path, win: object) -> None:
    layout = _layout(tmp_path)
    layout.root.mkdir(parents=True)
    _write_instance_meta(layout, pid=4242, created=99, job_name="Local\\libragent-bench-aa")
    meta = read_instance_meta(layout)
    assert meta is not None
    assert meta["pid"] == 4242
    assert meta["created"] == 99
    assert _job_name(layout) == "Local\\libragent-bench-aa"


def test_manifest_absent_reads_none(tmp_path: Path, win: object) -> None:
    layout = _layout(tmp_path)
    layout.root.mkdir(parents=True)
    assert read_instance_meta(layout) is None
    assert _job_name(layout) is None


def test_instance_running_rejects_recycled_pid(tmp_path: Path, win: object) -> None:
    layout = _layout(tmp_path)
    _write_manifest(layout, pid=1234, created=111, job_name="Local\\libragent-bench-01")
    assert instance_running(layout) is True
    # Same PID, different creation time: the process is not ours.
    win["created"] = 222  # type: ignore[index]
    assert instance_running(layout) is False
    win["created"] = 111  # type: ignore[index]
    win["alive"] = False  # type: ignore[index]
    assert instance_running(layout) is False


def test_guards_fail_closed_without_created_stamp(tmp_path: Path, win: object) -> None:
    """A manifest without a creation stamp never authorizes PID-targeted actions."""
    layout = _layout(tmp_path)
    layout.root.mkdir(parents=True)
    layout.pid_file.write_text("4242", encoding="utf-8")
    layout.instance_meta.write_text(
        json.dumps({"pid": 4242, "created": None, "job": "Local\\libragent-bench-07"}),
        encoding="utf-8",
    )
    assert _owns_pid(layout, 4242) is False
    assert instance_running(layout) is False


def test_stop_windows_null_created_never_taskkills(tmp_path: Path, win: object) -> None:
    layout = _layout(tmp_path)
    layout.root.mkdir(parents=True)
    layout.pid_file.write_text("4242", encoding="utf-8")
    layout.instance_meta.write_text(
        json.dumps({"pid": 4242, "created": None, "job": "Local\\libragent-bench-08"}),
        encoding="utf-8",
    )
    _stop_windows(layout, grace_sec=5.0)
    # No verified stamp: the PID must never be touched, only the job token.
    assert win["taskkill"] == []  # type: ignore[index]
    assert win["terminated"] == ["Local\\libragent-bench-08"]  # type: ignore[index]


def test_stop_windows_missing_manifest_never_taskkills(tmp_path: Path, win: object) -> None:
    layout = _layout(tmp_path)
    layout.root.mkdir(parents=True)
    # Stale PID file with no manifest at all: nothing may be stopped by PID.
    layout.pid_file.write_text("4242", encoding="utf-8")
    _stop_windows(layout, grace_sec=5.0)
    assert win["taskkill"] == []  # type: ignore[index]
    assert win["terminated"] == []  # type: ignore[index]


def test_owns_pid_uses_creation_time_guard(tmp_path: Path, win: object) -> None:
    layout = _layout(tmp_path)
    _write_manifest(layout, pid=7, created=111, job_name="Local\\libragent-bench-02")
    assert _owns_pid(layout, 7) is True
    win["created"] = 222  # type: ignore[index]
    assert _owns_pid(layout, 7) is False


def test_stop_windows_terminates_job_tree(tmp_path: Path, win: object) -> None:
    layout = _layout(tmp_path)
    _write_manifest(layout, pid=99, created=111, job_name="Local\\libragent-bench-03")
    _stop_windows(layout, grace_sec=0.0)
    assert win["terminated"] == ["Local\\libragent-bench-03"]  # type: ignore[index]
    # Job termination succeeded, so the taskkill fallback must not fire.
    assert win["taskkill"] == []  # type: ignore[index]
    assert not layout.pid_file.exists()
    assert not layout.instance_meta.exists()


def test_stop_windows_falls_back_to_taskkill(
    tmp_path: Path, win: object, monkeypatch: pytest.MonkeyPatch
) -> None:
    layout = _layout(tmp_path)
    _write_manifest(layout, pid=99, created=111, job_name="Local\\libragent-bench-04")
    monkeypatch.setattr(isolated_instance.win_process, "terminate_job_by_name", lambda name: False)
    _stop_windows(layout, grace_sec=0.0)
    assert [["taskkill", "/F", "/T", "/PID", "99"]] == win["taskkill"]  # type: ignore[index]


def test_stop_windows_no_instance_is_noop(tmp_path: Path, win: object) -> None:
    layout = _layout(tmp_path)
    layout.root.mkdir(parents=True)
    _stop_windows(layout, grace_sec=0.0)
    assert win["terminated"] == []  # type: ignore[index]
    assert win["taskkill"] == []  # type: ignore[index]


def test_start_reclaims_stale_windows_job(
    tmp_path: Path, win: object, monkeypatch: pytest.MonkeyPatch
) -> None:
    """``_start`` must reclaim a leftover job before spawn (#3126 G2.1).

    Calling ``reclaim_windows_instance`` directly would stay green if the
    production ``_start`` call were removed; this goes through ``_start``.
    """
    layout = _layout(tmp_path)
    layout.root.mkdir(parents=True)
    layout.run_dir.mkdir(parents=True)
    layout.data_dir.mkdir(parents=True)
    layout.seed_db.parent.mkdir(parents=True)
    layout.seed_meta.write_text(json.dumps({"port": 39999}), encoding="utf-8")
    layout.seed_db.write_bytes(b"")
    _write_manifest(layout, pid=42, created=111, job_name="Local\\libragent-bench-stale")
    win["alive"] = False  # type: ignore[index]  # recorded root already gone

    app_bin = tmp_path / "fake.exe"
    app_bin.write_bytes(b"MZ")

    spawned: list[object] = []

    class _FakeProc:
        pid = 777

        def poll(self) -> int | None:
            return None

    def fake_spawn(lay: object, command: object, env: object) -> _FakeProc:
        spawned.append((lay, command, env))
        return _FakeProc()

    monkeypatch.setattr(isolated_instance, "_port_in_use", lambda port: False)
    monkeypatch.setattr(isolated_instance, "_spawn_app", fake_spawn)
    monkeypatch.setattr(isolated_instance, "_wait_healthy", lambda *a, **k: True)
    monkeypatch.setattr(
        isolated_instance,
        "apply_prod_llm_settings",
        lambda _layout: {
            "source_db": "stub",
            "models_in_effect": [],
            "mixed_models": False,
        },
    )
    monkeypatch.setattr(isolated_instance, "issue_api_key", lambda _layout: "k")

    pid = isolated_instance._start(layout, app_bin, timeout_sec=5.0, reset_run=False)
    assert pid == 777
    assert win["terminated"] == ["Local\\libragent-bench-stale"]  # type: ignore[index]
    assert spawned, "_start must still spawn after reclaim"
    assert not layout.instance_meta.exists()  # reclaim cleared the stale manifest
    assert layout.pid_file.read_text(encoding="utf-8") == "777"


def test_instance_pids_empty_on_windows(tmp_path: Path, win: object) -> None:
    layout = _layout(tmp_path)
    layout.run_dir.mkdir(parents=True)
    assert instance_pids(layout) == []


def test_sandbox_refused_on_windows(tmp_path: Path, win: object) -> None:
    with pytest.raises(isolated_instance.InstanceError, match="Linux-only"):
        isolated_instance._check_sandbox_available()


def test_json_manifest_malformed_is_none(tmp_path: Path, win: object) -> None:
    layout = _layout(tmp_path)
    layout.root.mkdir(parents=True)
    layout.instance_meta.write_text("not json", encoding="utf-8")
    assert read_instance_meta(layout) is None
