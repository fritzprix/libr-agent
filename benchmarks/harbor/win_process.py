"""Windows process primitives for the isolated bench instance (#2905).

Windows has no ``/proc``, so the bench manager identifies instance processes
with two things it controls itself:

* a launch manifest recording ``pid`` + process creation time (a PID-reuse
  guard), and
* a **named job object** embedding a random per-launch token; every process
  the instance spawns joins that job, and ``TerminateJobObject`` stops the
  whole tree, detached sidecars included.

Processes are never selected by the image name ``libragent``. The job name
contains the per-launch token, so a stop can only ever reach the process tree
this manifest launched. Call these functions only on Windows (``sys.platform
== "win32"``); the module imports cleanly elsewhere so tests can stub it.
"""

from __future__ import annotations

import contextlib
import ctypes
import subprocess
import sys
import threading
from ctypes import wintypes

# Win32 JOB_OBJECT_* access rights (winnt.h). 0x0010 is SET_SECURITY_ATTRIBUTES —
# using it here made OpenJobObjectW succeed while TerminateJobObject failed with
# ERROR_ACCESS_DENIED (5) once a holder kept the name openable (#3126 G1.3).
_JOB_OBJECT_TERMINATE = 0x0008
_JOB_OBJECT_QUERY = 0x0004
_PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
# Access rights AssignProcessToJobObject requires on the process handle.
_PROCESS_SET_QUOTA = 0x0100
# PROCESS_TERMINATE is 0x0001 in the Win32 headers; 0x0020 is PROCESS_VM_WRITE,
# which does not carry the terminate right, so AssignProcessToJobObject fails
# with error 5 when the handle is opened with it (#3114 review G2.1).
_PROCESS_TERMINATE = 0x0001
_STILL_ACTIVE = 259

# Tiny process that OpenJobObjectWs a named job and sleeps. Closing the last
# CreateJobObject/OpenJobObject handle removes the name from the namespace even
# while assigned processes remain; this holder keeps the name openable so
# stop()'s terminate_job_by_name can find the job (#3126 G1.3). Prints
# "ready" once the handle is held so the launcher can close its own safely.
_HOLD_JOB_SCRIPT = (
    "import ctypes, sys, time\n"
    "from ctypes import wintypes\n"
    "k = ctypes.WinDLL('kernel32', use_last_error=True)\n"
    "k.OpenJobObjectW.restype = wintypes.HANDLE\n"
    "k.OpenJobObjectW.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.LPCWSTR]\n"
    f"h = k.OpenJobObjectW({_JOB_OBJECT_QUERY}, False, sys.argv[1])\n"
    "if not h:\n"
    "    raise SystemExit(f'OpenJobObjectW failed: {{ctypes.get_last_error()}}')\n"
    "print('ready', flush=True)\n"
    "time.sleep(10**9)\n"
)


class WinProcessError(RuntimeError):
    """A Win32 call needed by the bench manager failed."""


def _kernel32() -> ctypes.WinDLL:  # pragma: no cover - Windows only
    if sys.platform != "win32":
        raise WinProcessError("win_process helpers are Windows-only")
    return ctypes.WinDLL("kernel32", use_last_error=True)


def _check(handle: int, what: str) -> int:
    if not handle:
        raise WinProcessError(f"{what} failed: {ctypes.get_last_error()}")
    return handle


def pid_alive(pid: int) -> bool:
    """Whether ``pid`` still refers to a running process."""
    kernel32 = _kernel32()
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    handle = kernel32.OpenProcess(_PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        return False
    try:
        kernel32.GetExitCodeProcess.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
        exit_code = wintypes.DWORD()
        if not kernel32.GetExitCodeProcess(handle, ctypes.byref(exit_code)):
            return False
        return exit_code.value == _STILL_ACTIVE
    finally:
        kernel32.CloseHandle(handle)


def process_creation_time(pid: int) -> int | None:
    """Kernel-file-time creation stamp of ``pid``, or ``None`` if unavailable.

    Persisted in the launch manifest and re-checked before every signal: a
    recycled PID stamps differently, so a stale ``instance.pid`` can never
    point at an unrelated process.
    """
    kernel32 = _kernel32()
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    handle = kernel32.OpenProcess(_PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        return None
    try:
        kernel32.GetProcessTimes.argtypes = [
            wintypes.HANDLE,
            ctypes.POINTER(wintypes.FILETIME),
            ctypes.POINTER(wintypes.FILETIME),
            ctypes.POINTER(wintypes.FILETIME),
            ctypes.POINTER(wintypes.FILETIME),
        ]
        created = wintypes.FILETIME()
        exited = wintypes.FILETIME()
        kernel_time = wintypes.FILETIME()
        user_time = wintypes.FILETIME()
        # All four output pointers are required: GetProcessTimes writes through
        # each of them, so passing NULL for the unused ones is an access
        # violation, not a graceful failure (#3114).
        if not kernel32.GetProcessTimes(
            handle,
            ctypes.byref(created),
            ctypes.byref(exited),
            ctypes.byref(kernel_time),
            ctypes.byref(user_time),
        ):
            return None
        return (created.dwHighDateTime << 32) | created.dwLowDateTime
    finally:
        kernel32.CloseHandle(handle)


def create_job(name: str) -> int:
    """Create (or open) the named job object and return its handle."""
    kernel32 = _kernel32()
    kernel32.CreateJobObjectW.restype = wintypes.HANDLE
    kernel32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR]
    return _check(kernel32.CreateJobObjectW(None, name), "CreateJobObjectW")


def open_job(name: str) -> int | None:
    """Open an existing named job for termination, or ``None`` when absent."""
    kernel32 = _kernel32()
    kernel32.OpenJobObjectW.restype = wintypes.HANDLE
    kernel32.OpenJobObjectW.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.LPCWSTR]
    handle = kernel32.OpenJobObjectW(_JOB_OBJECT_TERMINATE, False, name)
    return handle or None


def open_process_for_assignment(pid: int) -> int:
    """Open ``pid`` with the rights :func:`assign_process` needs.

    ``subprocess.Popen`` exposes no process handle on Windows (#3114), so the
    launcher opens its own handle by PID after spawn and closes it once the
    process is in the job.
    """
    kernel32 = _kernel32()
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    return _check(
        kernel32.OpenProcess(_PROCESS_SET_QUOTA | _PROCESS_TERMINATE, False, pid),
        f"OpenProcess({pid}) for job assignment",
    )


def assign_process(job: int, process_handle: int) -> None:
    """Put ``process_handle`` into ``job``; processes it spawns later join too."""
    kernel32 = _kernel32()
    kernel32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
    if not kernel32.AssignProcessToJobObject(job, process_handle):
        raise WinProcessError(f"AssignProcessToJobObject failed: {ctypes.get_last_error()}")


def terminate_job(job: int) -> None:
    """Kill every process in the job, immediately."""
    kernel32 = _kernel32()
    kernel32.TerminateJobObject.argtypes = [wintypes.HANDLE, wintypes.UINT]
    if not kernel32.TerminateJobObject(job, 0):
        raise WinProcessError(f"TerminateJobObject failed: {ctypes.get_last_error()}")


def close_handle(handle: int) -> None:
    _kernel32().CloseHandle(handle)


def terminate_job_by_name(name: str) -> bool:
    """Terminate the named job if it still exists; ``False`` when it does not."""
    job = open_job(name)
    if job is None:
        return False
    try:
        terminate_job(job)
    finally:
        close_handle(job)
    return True


_HOLDER_READY_TIMEOUT_SEC = 10.0


def hold_job_open(name: str, job: int) -> subprocess.Popen[bytes]:
    """Spawn a process that keeps ``name`` openable until the job is terminated.

    Assigns the holder to ``job`` and waits until it has OpenJobObjectW'd the
    name **before** returning, so the launcher may then close its CreateJobObject
    handle. ``TerminateJobObject`` kills the holder with the rest of the tree.
    """
    creationflags = 0
    if sys.platform == "win32":
        # CREATE_NO_WINDOW keeps the holder off the console of the runner.
        creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    process = subprocess.Popen(
        [sys.executable, "-c", _HOLD_JOB_SCRIPT, name],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        creationflags=creationflags,
    )
    handle = None
    try:
        handle = open_process_for_assignment(process.pid)
        assign_process(job, handle)
        assert process.stdout is not None
        # The child's OpenJobObject must complete while our CreateJobObject
        # handle still keeps the name in the namespace. readline has no native
        # timeout on Windows pipes, so wait in a thread (S2.1).
        ready_box: list[bytes | None] = [None]

        def _read_ready() -> None:
            assert process.stdout is not None
            ready_box[0] = process.stdout.readline()

        reader = threading.Thread(target=_read_ready, daemon=True)
        reader.start()
        reader.join(timeout=_HOLDER_READY_TIMEOUT_SEC)
        if reader.is_alive():
            raise WinProcessError(
                f"job holder for {name!r} timed out waiting for ready "
                f"(>{_HOLDER_READY_TIMEOUT_SEC}s)"
            )
        ready = ready_box[0] or b""
        if b"ready" not in ready:
            stderr = b""
            if process.stderr is not None:
                with contextlib.suppress(Exception):
                    stderr = process.stderr.read(4096)
            raise WinProcessError(
                f"job holder for {name!r} did not signal ready "
                f"(stdout={ready!r}, stderr={stderr!r}, exit={process.poll()})"
            )
    except Exception:
        process.kill()
        with contextlib.suppress(Exception):
            process.wait(timeout=5)
        raise
    finally:
        if handle is not None:
            close_handle(handle)
    return process
