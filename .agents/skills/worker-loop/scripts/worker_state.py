#!/usr/bin/env python3
"""Shared foundation of worker-loop: paths, the one record file, cross-process
mutex, session identity, lease liveness, timing constants, repo-wide operating
state, and `status`.

One slot record, one mutex, one liveness decider (#3135):

  slots.json  one record per worker slot — who holds its lease, with which
              token, which claims it took, and which work it resumes (`current`)
  slots.json.lock  the one mutex around every read-modify-write of that file
  lease_is_live()  the one function answering "is this lease still entitled?"

`worker_slots.py` implements the record, `worker_claims.py` the claim view on
it, and `lease.py` ties one record to one tick. Every change happens inside the
mutex, and release and renewal require the token, so a run that lost its slot
cannot disturb the next owner. Only `lease_heartbeat.py` renews a live lease.

State lives in the main checkout at `<repo>/.worker-loop/`, a git-ignored path
shared by every worktree (override with $LOOP_STATE_DIR). State from the old
`<repo>/../<repo-name>.worktrees/.worker-loop/` is copied there on first use,
and the pre-#3135 files (`checkins.json`, `claims.json`, `<worker>/tick.lock`,
`<worker>/state.json`) are merged into `slots.json` on first record access.
Agents inspect or change state only through this CLI, never by reading or
writing the files.

CLI:
  worker_state.py claim   --worker W --token T --ref issue:N     0 claimed, 1 held by another worker, 2 error, 4 lease lost
  worker_state.py release --worker W --token T --ref pr:N        release our own claim; 2 error, 4 lease lost
  worker_state.py set-current --worker W --ref issue:N [--branch B] [--token T]   set the record's `current`
  worker_state.py clear-current --worker W [--token T]           clear `current` (the claim is released separately)
  worker_state.py list                                           print every live claim, by ref
  worker_state.py status                                         every slot, claim, and orphaned slot

Owner questions and CI attempt counts live on GitHub (the `needs-owner` label and
worker-loop comment markers), not here.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import uuid
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Callable

DEFAULT_WORKER = "worker"
WORKER_NAME = re.compile(r"^[a-z][a-z0-9-]{0,31}$")
EXIT_LEASE_LOST = 4
_HOLDER_ENV = "WORKER_LOOP_HOLDER_PID"
# Checked in order. Harnesses that expose a stable per-session ID go here.
_SESSION_ENVS = ("WORKER_LOOP_SESSION_ID", "CLAUDE_CODE_SESSION_ID")
_TRANSIENT_SHELLS = frozenset({"bash", "sh", "zsh", "dash", "fish", "pwsh", "cmd"})
# Windows process-termination query (PROCESS_QUERY_LIMITED_INFORMATION).
_WIN_PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
_WIN_STILL_ACTIVE = 259  # STILL_ACTIVE is 0x00000103, not 0x100
# OpenProcess: this code means the PID does not exist. Any other error
# (including ERROR_ACCESS_DENIED = 5) means the process is alive.
_WIN_ERROR_INVALID_PARAMETER = 87
_WIN_TH32CS_SNAPPROCESS = 0x2  # CreateToolhelp32Snapshot: list all processes

# --- Timing constants (#3135): defined once here, imported everywhere. Env overrides stay. ---
# A lease nobody renewed for this long is abandoned, unless a live PID proves
# its session still exists. The heartbeat renews it while the tick runs.
LEASE_TTL_SECONDS = 1800
# The heartbeat renews every INTERVAL and gives up after MAX_LIFETIME:
# app-scoped owners have no per-tick process to watch, so the ceiling is what
# finally stops renewing a crashed app's tick and lets the TTL reclaim the slot.
HEARTBEAT_INTERVAL_SECONDS = 300.0  # six renewals per TTL
HEARTBEAT_MAX_LIFETIME_SECONDS = 2 * 3600.0
# How long a dead slot must stay silent before its work may be taken over.
ORPHAN_AFTER_SECONDS = 7200
# Automatic slot names are worker, worker-2, ..., worker-MAX_AUTO_SLOTS.
MAX_AUTO_SLOTS = 32


class StateFileCorrupt(RuntimeError):
    """An existing state file could not be read or parsed.

    Callers must stop rather than write: a state file we cannot read is still
    data, and saving over it would wipe it (#2612).
    """


class LeaseLost(RuntimeError):
    """The slot record no longer belongs to this token.

    Raised from inside the same mutex section as the write it guards, so a
    takeover between an outside ownership check and the write cannot slip a
    stale run's change into the new owner's record (#3135 G1.2).
    """


def worker_name(explicit: str | None = None) -> str:
    name = explicit or os.environ.get("WORKER_ID") or DEFAULT_WORKER
    if not WORKER_NAME.match(name):
        raise ValueError(f"invalid worker name: {name!r}")
    return name


_MIGRATED_MARKER = "migrated-to-main"


def _migrate_legacy_state(legacy: Path, target: Path) -> None:
    """Copy the pre-#2793 state dir to `target` once; the old dir is left untouched.

    The copy is built beside `target` and renamed into place, so `target` never
    exists half-filled. Mutex files are skipped (they are recreated empty), and
    the copy holds the claims mutex so a claim cannot change mid-copy.
    """
    tmp = target.with_name(f"{target.name}.migrating-{os.getpid()}")
    try:
        with exclusive(legacy / "claims.json.lock"):
            shutil.copytree(legacy, tmp, ignore=shutil.ignore_patterns("*.json.lock", "*.guard"))
        os.replace(tmp, target)
    except OSError:
        # Another process won the race (target now exists), or the copy failed.
        if not target.exists():
            raise
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    # The marker lives in the old dir, so it survives deleting `target` (e.g. `git clean -fdx`).
    (legacy / _MIGRATED_MARKER).write_text("state copied to the main checkout (#2793)\n", encoding="utf-8")


def state_root() -> Path:
    env = os.environ.get("LOOP_STATE_DIR")
    if env:
        return Path(env)
    out = subprocess.run(
        ["git", "rev-parse", "--git-common-dir"], capture_output=True, text=True, check=True
    ).stdout.strip()
    common = Path(out).resolve()
    repo_root = common.parent if common.name == ".git" else common
    root = repo_root / ".worker-loop"
    legacy = repo_root.parent / f"{repo_root.name}.worktrees" / ".worker-loop"
    if not root.exists() and legacy.is_dir() and not (legacy / _MIGRATED_MARKER).exists():
        _migrate_legacy_state(legacy, root)
    return root


def shared_path() -> Path:
    return state_root() / "shared.json"


def _host() -> str:
    try:
        return socket.gethostname()
    except OSError:
        return "unknown"


@dataclass(frozen=True)
class ProcessInfo:
    comm: str
    cmdline: list[str]
    ppid: int


# Tests inject a pid → ProcessInfo map here (see test_worker_state.py).
_process_info_lookup: Callable[[int], ProcessInfo | None] | None = None


def _proc_stat_fields(pid: int) -> list[str]:
    """Fields of /proc/PID/stat after the comm field, which may contain spaces."""
    return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()


def _linux_ppid(pid: int) -> int:
    try:
        return int(_proc_stat_fields(pid)[1])
    except (OSError, ValueError, IndexError):
        return 0


def _read_cmdline(pid: int) -> list[str]:
    try:
        raw = Path(f"/proc/{pid}/cmdline").read_bytes()
        return [part.decode(errors="replace") for part in raw.split(b"\0") if part]
    except OSError:
        return []


def _ps(pid: int, field: str) -> str:
    """One `ps` field, for POSIX systems without /proc (macOS)."""
    try:
        result = subprocess.run(
            ["ps", "-o", f"{field}=", "-p", str(pid)], capture_output=True, text=True
        )
    except OSError:
        return ""
    return result.stdout.strip() if result.returncode == 0 else ""


def _process_info(pid: int) -> ProcessInfo | None:
    if pid <= 0:
        return None
    if _process_info_lookup is not None:
        return _process_info_lookup(pid)
    if sys.platform == "win32":
        return _win_process_info(pid)
    if Path("/proc/self/stat").exists():
        try:
            comm = Path(f"/proc/{pid}/comm").read_text().strip()
        except OSError:
            return None
        return ProcessInfo(comm=comm, cmdline=_read_cmdline(pid), ppid=_linux_ppid(pid))
    comm = _ps(pid, "comm")
    if not comm:
        return None
    try:
        ppid = int(_ps(pid, "ppid") or 0)
    except ValueError:
        ppid = 0
    return ProcessInfo(comm=comm, cmdline=_ps(pid, "args").split(), ppid=ppid)


def _pid_start(pid: int) -> str | None:
    """A value that changes when `pid` is reused; None where it cannot be read."""
    if sys.platform == "win32":
        return _win_pid_start(pid)
    try:
        if Path("/proc/self/stat").exists():
            return _proc_stat_fields(pid)[19]
    except (OSError, IndexError):
        return None
    return _ps(pid, "lstart") or None


def _comm_base(comm: str) -> str:
    base = comm.rsplit("/", 1)[-1].lower()
    return base[: -len(".exe")] if base.endswith(".exe") else base


def _is_transient_shell(info: ProcessInfo) -> bool:
    base = _comm_base(info.comm)
    if base not in _TRANSIENT_SHELLS and not base.startswith("bash"):
        return False
    lowered = [arg.lower() for arg in info.cmdline]
    return "-c" in info.cmdline or "/c" in lowered


def _is_script_runner(info: ProcessInfo) -> bool:
    base = _comm_base(info.comm)
    if base.startswith("python"):
        return any(name in " ".join(info.cmdline).lower() for name in ("tick_gate", "worker_state", "lease_run"))
    return base.startswith("ruby")


def _is_app_holder(info: ProcessInfo) -> bool:
    """LibrAgent desktop: one long-lived PID shared by all of its sessions."""
    return "libragent" in " ".join(info.cmdline).lower() or _comm_base(info.comm) == "libragent"


def _is_session_holder(info: ProcessInfo) -> bool:
    """A long-lived process that exists once per agent session (Claude Code)."""
    if _comm_base(info.comm) == "claude":
        return True
    # npm-installed Claude Code runs as `node .../claude`.
    return (
        _comm_base(info.comm).startswith("node")
        and len(info.cmdline) > 1
        and _comm_base(info.cmdline[1]) == "claude"
    )


def resolve_holder(explicit: int | None = None) -> tuple[int | None, str | None]:
    """(pid, kind) of the process that outlives this tick; kind is 'session' or 'app'.

    Walks parent processes through /proc, `ps`, or the Windows process snapshot
    (which gives names and parents but no command lines). Tests inject a lookup
    and exercise the walk on every platform.
    """
    env = os.environ.get(_HOLDER_ENV)
    declared = explicit if explicit is not None else (int(env) if env else None)
    if declared is not None:
        info = _process_info(declared)
        return declared, "app" if info and _is_app_holder(info) else "session"

    pid = os.getppid()
    for _ in range(40):
        info = _process_info(pid)
        if info is None:
            break
        if _is_transient_shell(info) or _is_script_runner(info):
            pid = info.ppid
            continue
        if _is_app_holder(info):
            return pid, "app"
        if _is_session_holder(info):
            return pid, "session"
        pid = info.ppid
    return None, None


def resolve_holder_pid(explicit: int | None = None) -> int | None:
    return resolve_holder(explicit)[0]


@dataclass(frozen=True)
class Owner:
    """Who holds a lease. `id` is stable across every command of one session.

    scope 'session': one agent session; a second tick from it is a duplicate.
    scope 'app':     a process shared by many sessions; duplicates cannot be told apart.
    scope 'anon':    nothing identifies the session; the tick token is all we have.
    pid_bound:       the PID lives exactly as long as the session, so a live PID
                     proves the session exists however long ago it last renewed.
    """

    id: str
    scope: str
    pid: int | None = None
    pid_start: str | None = None
    pid_bound: bool = False

    def record(self) -> dict:
        record: dict = {"owner": self.id, "scope": self.scope, "host": _host()}
        if self.pid is not None:
            record["pid"] = self.pid
            record["pidBound"] = self.pid_bound
            if self.pid_start:
                record["pidStart"] = self.pid_start
        return record


def resolve_owner(explicit_pid: int | None = None, session: str | None = None) -> Owner:
    pid, kind = resolve_holder(explicit_pid)
    start = _pid_start(pid) if pid else None
    bound = kind == "session"
    session = session or next((os.environ[e] for e in _SESSION_ENVS if os.environ.get(e)), None)
    if session:
        return Owner(f"session:{session}", "session", pid, start, bound)
    if kind == "session":
        return Owner(f"pid:{pid}:{start}", "session", pid, start, True)
    if kind == "app":
        return Owner(f"app:{pid}:{start}", "app", pid, start, False)
    return Owner(f"anon:{uuid.uuid4().hex}", "anon")


def _win_process_info(pid: int) -> ProcessInfo | None:
    """Image name and parent PID of `pid` from a toolhelp snapshot; None if it is not running.

    The snapshot has no command line, so `cmdline` is empty.
    """
    import ctypes
    from ctypes import wintypes

    class ProcessEntry32W(ctypes.Structure):
        _fields_ = [
            ("dwSize", wintypes.DWORD),
            ("cntUsage", wintypes.DWORD),
            ("th32ProcessID", wintypes.DWORD),
            ("th32DefaultHeapID", ctypes.c_size_t),
            ("th32ModuleID", wintypes.DWORD),
            ("cntThreads", wintypes.DWORD),
            ("th32ParentProcessID", wintypes.DWORD),
            ("pcPriClassBase", ctypes.c_long),
            ("dwFlags", wintypes.DWORD),
            ("szExeFile", ctypes.c_wchar * 260),
        ]

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.CreateToolhelp32Snapshot.restype = wintypes.HANDLE
    kernel32.CreateToolhelp32Snapshot.argtypes = (wintypes.DWORD, wintypes.DWORD)
    kernel32.Process32FirstW.argtypes = kernel32.Process32NextW.argtypes = (
        wintypes.HANDLE,
        ctypes.POINTER(ProcessEntry32W),
    )
    kernel32.CloseHandle.argtypes = (wintypes.HANDLE,)
    snapshot = kernel32.CreateToolhelp32Snapshot(_WIN_TH32CS_SNAPPROCESS, 0)
    if snapshot in (None, ctypes.c_void_p(-1).value):
        return None
    try:
        entry = ProcessEntry32W()
        entry.dwSize = ctypes.sizeof(entry)
        found = kernel32.Process32FirstW(snapshot, ctypes.byref(entry))
        while found:
            if entry.th32ProcessID == pid:
                return ProcessInfo(comm=entry.szExeFile, cmdline=[], ppid=entry.th32ParentProcessID)
            found = kernel32.Process32NextW(snapshot, ctypes.byref(entry))
        return None
    finally:
        kernel32.CloseHandle(snapshot)


def _win_pid_start(pid: int) -> str | None:
    """The process creation time from GetProcessTimes; None if it cannot be read."""
    import ctypes
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.OpenProcess.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    kernel32.GetProcessTimes.argtypes = (wintypes.HANDLE, *[ctypes.POINTER(wintypes.FILETIME)] * 4)
    kernel32.CloseHandle.argtypes = (wintypes.HANDLE,)
    handle = kernel32.OpenProcess(_WIN_PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        return None
    try:
        created, exited, kernel, user = (wintypes.FILETIME() for _ in range(4))
        if not kernel32.GetProcessTimes(
            handle,
            ctypes.byref(created),
            ctypes.byref(exited),
            ctypes.byref(kernel),
            ctypes.byref(user),
        ):
            return None
        return str((created.dwHighDateTime << 32) | created.dwLowDateTime)
    finally:
        kernel32.CloseHandle(handle)


def _win_pid_alive(pid: int) -> bool:
    """Windows PID liveness probe via kernel32 (there is no os.kill(pid, 0)).

    A failed OpenProcess is not proof the PID is dead. ERROR_INVALID_PARAMETER
    (87) means the PID does not exist. Any other error, including
    ERROR_ACCESS_DENIED (5), means the process is alive but not queryable.
    """
    import ctypes
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.OpenProcess.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    kernel32.GetExitCodeProcess.argtypes = (wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD))
    handle = kernel32.OpenProcess(
        _WIN_PROCESS_QUERY_LIMITED_INFORMATION, False, pid
    )
    if not handle:
        return ctypes.get_last_error() != _WIN_ERROR_INVALID_PARAMETER
    try:
        exit_code = wintypes.DWORD()
        if not kernel32.GetExitCodeProcess(handle, ctypes.byref(exit_code)):
            return True  # cannot query: assume alive, TTL will eventually free the slot
        return exit_code.value == _WIN_STILL_ACTIVE
    finally:
        kernel32.CloseHandle(handle)


def _pid_alive(pid: int | None) -> bool:
    if not pid:
        return False
    if sys.platform == "win32":
        return _win_pid_alive(int(pid))
    try:
        os.kill(pid, 0)
        return True
    except OSError:
        return False


def pid_alive(pid: int | None) -> bool:
    """Is this process still running? Public form of the lease liveness check."""
    return _pid_alive(pid)


def pid_start(pid: int | None) -> str | None:
    """When this process started, or None where it cannot be read.

    The value changes when a PID is reused, so a recorded PID plus its start
    identifies one process across time.
    """
    return _pid_start(int(pid)) if pid else None


def lease_renewed_at(record: dict) -> float:
    """When the run that wrote this slot record last proved it was alive."""
    return float(record.get("renewedAt") or record.get("startedAt") or 0)


def lease_expired(record: dict) -> bool:
    return time.time() - lease_renewed_at(record) > LEASE_TTL_SECONDS


def lease_is_live(record: dict | None) -> bool:
    """The one liveness decider: is the run that wrote this slot record still entitled to it?

    A dead PID ends it. A live session-bound PID keeps it however old: a running
    session's work is never taken by anyone else. Everything else needs renewal,
    which only `lease_heartbeat.py` does. A record without lease fields (a
    durable record holding only `claims`/`current`) is never live.
    """
    if not isinstance(record, dict) or not record or "token" not in record:
        return False
    pid = record.get("pid")
    if pid:
        if not _pid_alive(int(pid)):
            return False
        started = record.get("pidStart")
        if started and _pid_start(int(pid)) not in (None, started):
            return False  # the PID was reused by another process
        if record.get("pidBound"):
            return True
    return not lease_expired(record)


# A reader that has the target open holds the rename back on Windows: `os.replace`
# raises PermissionError ([WinError 5] access denied, or [WinError 32] sharing
# violation) until that handle closes. Such a handle is short-lived, so wait for it
# instead of failing the write. A handle that never closes still raises (#3079).
REPLACE_RETRY_SECONDS = 0.05
REPLACE_RETRY_ATTEMPTS = 40


def _replace_waiting_for_open_handles(tmp: str, target: Path) -> None:
    """Rename `tmp` over `target`, retrying briefly while another handle blocks it."""
    for attempt in range(1, REPLACE_RETRY_ATTEMPTS + 1):
        try:
            os.replace(tmp, target)
            return
        except PermissionError:
            if attempt == REPLACE_RETRY_ATTEMPTS:
                raise
            time.sleep(REPLACE_RETRY_SECONDS)


def atomic_write_json(path: Path, data: dict) -> None:
    """Write JSON through a temp file and rename, so readers never see a partial file."""
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.", suffix=".tmp")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            json.dump(data, f, ensure_ascii=False, indent=2)
        _replace_waiting_for_open_handles(tmp, path)
    except BaseException:
        Path(tmp).unlink(missing_ok=True)
        raise


def read_json(path: Path) -> dict:
    """Read a JSON object file. A missing file is empty; an existing file that
    cannot be read, parsed, or is not an object raises StateFileCorrupt so that
    no caller ever saves over data it failed to understand (#2612).

    utf-8-sig also strips a UTF-8 BOM, e.g. when the file was rewritten by
    PowerShell 5.1 `Set-Content -Encoding UTF8`.
    """
    if not path.is_file():
        return {}
    try:
        data = json.loads(path.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError) as e:
        raise StateFileCorrupt(f"{path} is not readable JSON: {e}") from e
    if not isinstance(data, dict):
        raise StateFileCorrupt(f"{path} does not contain a JSON object")
    return data


def _try_os_lock(fd: int) -> None:
    if sys.platform == "win32":
        import msvcrt

        os.lseek(fd, 0, os.SEEK_SET)
        msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
    else:
        import fcntl

        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)


def _os_unlock(fd: int) -> None:
    if sys.platform == "win32":
        import msvcrt

        os.lseek(fd, 0, os.SEEK_SET)
        msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
    # POSIX: closing the descriptor drops the flock.


@contextmanager
def exclusive(lock_path: Path, timeout: float = 10.0):
    """Cross-process mutex for one read-modify-write of a shared file.

    An OS lock on a file that is never deleted: the kernel drops it when the
    holder dies, so there is no stale state to break, and breaking a stale lock
    can never let two writers in.
    """
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    fd = os.open(lock_path, os.O_RDWR | os.O_CREAT, 0o644)
    deadline = time.monotonic() + timeout
    try:
        while True:
            try:
                _try_os_lock(fd)
                break
            except OSError:
                if time.monotonic() > deadline:
                    raise TimeoutError(f"could not acquire {lock_path}") from None
                time.sleep(0.01)
        try:
            yield
        finally:
            _os_unlock(fd)
    finally:
        os.close(fd)


# --- Repo-wide operating state ------------------------------------------------
# Owner questions and CI attempts live on GitHub.

# Questions recorded by older versions; `status` lists them until they are moved
# to GitHub, and nothing writes new ones.
_LEGACY_QUESTIONS = "needsUser"


def _load_shared(path: Path) -> dict:
    """Read shared.json: only legacy owner questions remain in it."""
    shared: dict = {}
    if path.is_file():
        data = read_json(path)
        if data.get(_LEGACY_QUESTIONS):
            shared[_LEGACY_QUESTIONS] = data[_LEGACY_QUESTIONS]
    return shared


@contextmanager
def _shared_update():
    path = shared_path()
    with exclusive(path.with_name(path.name + ".lock")):
        shared = _load_shared(path)
        yield shared
        atomic_write_json(path, shared)


def clear_legacy_question(ref: str) -> None:
    """Drop a pre-GitHub question after it was posted with the `needs-owner` label."""
    with _shared_update() as shared:
        remaining = [i for i in shared.get(_LEGACY_QUESTIONS, []) if i.get("ref") != ref]
        if remaining:
            shared[_LEGACY_QUESTIONS] = remaining
        else:
            shared.pop(_LEGACY_QUESTIONS, None)


def status() -> dict:
    """Everything an operator needs, for every worker that left a trace."""
    import worker_claims
    import worker_slots

    records = worker_slots.load_records()
    claims = worker_claims.load_claims()
    orphaned = worker_slots.orphaned_slots()
    orphaned_names = {entry["worker"] for entry in orphaned}
    workers = {}
    for name in sorted(records):
        record = records[name]
        live = lease_is_live(record)
        workers[name] = {
            "slot": worker_slots.lease_fields(record) or None,
            "slotLive": live,
            "tickRunning": live,
            "current": record.get("current"),
            "claims": sorted(r for r, c in claims.items() if c.get("worker") == name),
            "orphaned": name in orphaned_names,
        }
    shared = _load_shared(shared_path())
    return {"workers": workers, "orphaned": orphaned, **shared}


def lookup_next_item(worker: str):
    """Best-effort next-item lookup for the release handoff hint (#3809).

    Environment hooks keep unit tests off the GitHub CLI:
    ``WORKER_STATE_NEXT_ITEM=<json>`` returns that item (blank means none)
    and ``WORKER_STATE_NEXT_ITEM_RAISES=1`` simulates a lookup failure.
    Without the hooks the live ``next_item.next_item`` is used and any
    GitHub/JSON error degrades to ``None``.
    """
    env_item = os.environ.get("WORKER_STATE_NEXT_ITEM")
    if env_item is not None:
        return json.loads(env_item) if env_item.strip() else None
    if os.environ.get("WORKER_STATE_NEXT_ITEM_RAISES") == "1":
        raise RuntimeError("simulated next-item lookup failure")
    try:
        import next_item

        return next_item.next_item(worker)
    except Exception:
        return None


def print_next_hint(worker: str) -> None:
    """Print NEXT/HINT after a successful release so a worker with runnable
    work left keeps going instead of unlocking (#3809). Best-effort: any
    lookup failure leaves the plain RELEASED output and exit code untouched.
    """
    try:
        item = lookup_next_item(worker)
    except Exception:
        return
    if not isinstance(item, dict) or item.get("kind") not in ("pr", "issue"):
        return
    ref = f"{item.get('kind')}:{item.get('number')}"
    print(f"NEXT {json.dumps(item, ensure_ascii=False)}")
    print(
        f"HINT: runnable work remains — claim it and continue instead of unlocking: "
        f"python3 {Path(__file__).parent / 'worker_state.py'} claim "
        f"--worker {worker} --token TOKEN --ref {ref}"
    )


def main() -> None:
    import worker_claims
    import worker_slots

    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument(
        "command",
        choices=[
            "claim", "release", "set-current", "clear-current", "list", "status",
            "needs-user", "ci-attempt",
        ],
    )
    parser.add_argument("--worker", default=None, help="Worker name (default: $WORKER_ID)")
    parser.add_argument("--token", default=None, help="Tick token from `tick_gate.py --lock`")
    parser.add_argument("--ref", default=None, help="issue:N or pr:N")
    parser.add_argument("--branch", default=None, help="With set-current: the work's branch")
    parser.add_argument("--question", default=None)
    parser.add_argument("--pr", type=int, default=None)
    parser.add_argument("--clear", action="store_true")
    args = parser.parse_args()

    # Exit 1 means only "another worker holds it"; every failure here is 2, so
    # an unreadable record file is never mistaken for a held claim.
    try:
        if args.command == "list":
            print(json.dumps(worker_claims.load_claims(), ensure_ascii=False, indent=2))
        elif args.command == "status":
            print(json.dumps(status(), ensure_ascii=False, indent=2))
        elif args.command == "needs-user" and args.clear:
            clear_legacy_question(args.ref)
            print("CLEARED")
        elif args.command in ("needs-user", "ci-attempt"):
            sys.stderr.write(
                f"worker_state error: `{args.command}` is removed; ask the owner with the `needs-owner` "
                "label (see SKILL.md). CI failures have no attempt limit.\n"
            )
            sys.exit(2)
        elif args.command in ("set-current", "clear-current"):
            worker = worker_name(args.worker)
            # #3031: a call without a token cannot prove it is this tick, so it
            # is refused instead of writing another run's `current`.
            if not args.token:
                print(
                    "REFUSED: set-current/clear-current require --token "
                    "(the one printed by `tick_gate.py --lock`)"
                )
                sys.exit(2)
            # The ownership check runs inside the same mutex section as the
            # write: a takeover between check and write cannot slip a stale
            # run's change into the new owner's record (#3135 G1.2).
            try:
                if args.command == "clear-current":
                    worker_slots.set_current(worker, None, token=args.token)
                    print(f"CLEARED current for {worker}")
                else:
                    if not args.ref or not worker_claims.REF_FORMAT.match(args.ref):
                        raise ValueError("--ref issue:N or pr:N is required")
                    worker_slots.set_current(
                        worker, {"ref": args.ref, "branch": args.branch}, token=args.token
                    )
                    print(f"SET current for {worker}: {args.ref} on {args.branch or '(no branch)'}")
            except LeaseLost:
                print(f"LEASE LOST: {worker} no longer holds this tick; stop working")
                sys.exit(EXIT_LEASE_LOST)
        else:
            if not args.ref:
                raise ValueError("--ref is required")
            worker = worker_name(args.worker)
            if not args.token:
                print("REFUSED: claim/release require --token (the one printed by `tick_gate.py --lock`)")
                sys.exit(2)
            # The ownership check runs inside the same mutex section as the
            # claim write (#3135 G1.2).
            try:
                if args.command == "release":
                    released = worker_claims.release(worker, args.ref, token=args.token)
                    print("RELEASED" if released else "NOT HELD")
                    if released:
                        print_next_hint(worker)
                    return
                holder = worker_claims.claim(worker, args.ref, token=args.token)
            except LeaseLost:
                print(f"LEASE LOST: {worker} no longer holds this tick; stop working")
                sys.exit(EXIT_LEASE_LOST)
            if holder:
                print(f"HELD by {holder}")
                sys.exit(1)
            print(f"CLAIMED {args.ref} for {worker}")
    except (StateFileCorrupt, TimeoutError, OSError, ValueError, TypeError, KeyError) as e:
        sys.stderr.write(f"worker_state error: {e}\n")
        sys.exit(2)


if __name__ == "__main__":
    # Run through the importable module, so the exception classes here are the
    # same ones worker_claims and worker_slots raise.
    import worker_state as _module

    _module.main()
