#!/usr/bin/env python3
"""Due-task gate for producer-loop.

Picks the producer task that is most overdue, and holds the `producer` slot of
the worker-loop lease primitive (lease.py on slots.json) for the tick, so both
loops share one record, one mutex, and one liveness decider (#3135).

Usage:
  producer_gate.py [--lock] [--pid N]   -> RUN <task> | NOOP | BUSY
  producer_gate.py --task T [--lock]    -> RUN T (run one task now, due or not)
  producer_gate.py --done T [--unlock]  -> record a finished run of T
  producer_gate.py --unlock             -> release the producer slot
  producer_gate.py --status             -> print periods and last runs

Exit codes: 0 RUN or done, 1 NOOP, 2 BUSY, 3 ERROR, 5 SKILLS STALE.
"""
from __future__ import annotations

import argparse
import sys
import time
from pathlib import Path

_WORKER_SCRIPTS = Path(__file__).resolve().parents[2] / "worker-loop" / "scripts"
if str(_WORKER_SCRIPTS) not in sys.path:
    sys.path.insert(0, str(_WORKER_SCRIPTS))

_LOOP_SHARED = Path(__file__).resolve().parents[2] / "loop-shared" / "scripts"
if str(_LOOP_SHARED) not in sys.path:
    sys.path.insert(0, str(_LOOP_SHARED))

import lease  # noqa: E402
import lease_heartbeat  # noqa: E402
import loop_base  # noqa: E402
import worker_slots  # noqa: E402
import worker_state  # noqa: E402
from worker_state import StateFileCorrupt, atomic_write_json, read_json  # noqa: E402

EXIT_RUN = 0
EXIT_NOOP = 1
EXIT_BUSY = 2
EXIT_ERROR = 3

TASKS = ("security", "e2e", "uiux", "regression", "usage-logs", "doc-drift", "cleanup", "e2e-plan")
DEFAULT_PERIOD_SECONDS = 24 * 60 * 60  # one day; override per task in state.json "periods"

PRODUCER_SLOT = "producer"


def default_state_path() -> Path:
    """`.producer-loop/state.json` next to the shared `.worker-loop` state root."""
    return worker_state.state_root().parent / ".producer-loop" / "state.json"


def load_state(path: Path) -> dict:
    return read_json(path)


def save_state(path: Path, state: dict) -> None:
    """Refuse to write over a state file we cannot read; that is the #2612 wipe."""
    if path.is_file():
        read_json(path)
    atomic_write_json(path, state)


def period_seconds(state: dict, task: str) -> int:
    value = (state.get("periods") or {}).get(task)
    if isinstance(value, (int, float)) and not isinstance(value, bool) and value > 0:
        return int(value)
    return DEFAULT_PERIOD_SECONDS


def select_due_task(state: dict, now: float) -> str | None:
    """Return the most overdue task, or None when no task is due. Ties keep TASKS order."""
    last_runs = state.get("lastRun") or {}
    best: tuple[float, str] | None = None
    for task in TASKS:
        overdue = now - float(last_runs.get(task, 0)) - period_seconds(state, task)
        if overdue >= 0 and (best is None or overdue > best[0]):
            best = (overdue, task)
    return best[1] if best else None


def unlock() -> None:
    """Release the producer slot. The operator path, as `--unlock` always was:
    the recorded heartbeat stops first so it cannot renew what was freed."""
    lease_heartbeat.stop(PRODUCER_SLOT)
    worker_slots.force_release_lease(PRODUCER_SLOT)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--state-file", type=Path, default=None)
    parser.add_argument("--task", choices=TASKS, help="Run this task now, due or not")
    parser.add_argument("--done", choices=TASKS, help="Record a finished run of this task")
    parser.add_argument("--lock", action="store_true", help="Take the producer slot on RUN")
    parser.add_argument("--pid", type=int, default=None)
    parser.add_argument("--unlock", action="store_true", help="Release the producer slot")
    parser.add_argument("--status", action="store_true")
    args = parser.parse_args(argv)

    state_path = args.state_file or default_state_path()
    state = load_state(state_path)

    try:
        if args.status:
            last_runs = state.get("lastRun") or {}
            for task in TASKS:
                print(f"{task}: period={period_seconds(state, task)}s lastRun={last_runs.get(task, 'never')}")
            return EXIT_RUN

        if args.done:
            state.setdefault("lastRun", {})[args.done] = int(time.time())
            save_state(state_path, state)
            print(f"DONE {args.done}")
            if args.unlock:
                unlock()
                print("UNLOCKED")
            return EXIT_RUN

        if args.unlock:
            unlock()
            print("UNLOCKED")
            return EXIT_RUN

        if worker_slots.is_live(PRODUCER_SLOT):
            print("BUSY (tick in progress)")
            return EXIT_BUSY

        stopped = loop_base.gate_sync()
        if stopped is not None:
            return stopped

        task = args.task or select_due_task(state, time.time())
        if task is None:
            print("NOOP")
            return EXIT_NOOP
        if args.lock:
            owner = worker_state.resolve_owner(args.pid)
            try:
                held = lease.acquire(owner, PRODUCER_SLOT)
            except worker_slots.SlotBusy as e:
                print(f"BUSY ({e})")
                return EXIT_BUSY
            print(f"TOKEN {held.token}")
        print(f"RUN {task}")
        return EXIT_RUN
    except (StateFileCorrupt, TimeoutError, OSError, ValueError) as e:
        sys.stderr.write(f"producer_gate state file error: {e}\n")
        return EXIT_ERROR
    except Exception as e:  # noqa: BLE001 - report any gate failure as ERROR, never as NOOP
        sys.stderr.write(f"producer_gate error: {e}\n")
        return EXIT_ERROR


if __name__ == "__main__":
    sys.exit(main())
