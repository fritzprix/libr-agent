#!/usr/bin/env python3
"""Preflight gate for worker-loop.

`--lock` takes a slot and returns RUN when this slot has `current` work, when
another slot's run died with `current` work (one `ORPHANED <slot> <ref> ...`
line per such slot; `worker_worktree.py takeover` resumes it), or when
`next_item.py` finds work: a PR that needs the worker or a free `approved`
issue. It returns NOOP only when none of these exist, so a tick never idles
while work exists. NOOP exits 1, so an external scheduler
(`python3 tick_gate.py && ...`) does not start the agent.

Exit codes:
  0 - RUN (there is work)
  1 - NOOP (no current work, no orphaned work, no next item)
  2 - BUSY (no slot for this tick; the printed reason says why, and only
      `slot-held` or `no-free-slot` means other workers exist)
  3 - ERROR (authentication, network, or GraphQL failure; not NOOP)
  4 - LEASE LOST (this tick no longer owns its slot: stop working, touch nothing)
  5 - BASE SYNC STOPPED (the loop base cannot fast-forward; escalate, stop the tick)

--lock prints `WORKER <name>` and `TOKEN <token>`. Pass both to every later
command of the tick. --renew extends the lease and is the ownership check before
destructive git operations and pushes. Long commands run under lease_run.py.
"""
from __future__ import annotations

import argparse
import os
import sys
import time
from pathlib import Path

import issue_candidates
import lease
import lease_heartbeat
import next_item
import worker_claims
import worker_slots
import worker_state

_LOOP_SHARED = Path(__file__).resolve().parents[2] / "loop-shared" / "scripts"
if str(_LOOP_SHARED) not in sys.path:
    sys.path.insert(0, str(_LOOP_SHARED))

import loop_base  # noqa: E402

EXIT_RUN = 0
EXIT_NOOP = 1
EXIT_BUSY = 2
EXIT_ERROR = 3
EXIT_LEASE_LOST = worker_state.EXIT_LEASE_LOST

# One class, so issue_candidates can tell an optional lookup failed through our gh.
GhError = issue_candidates.GhError


def _finish_tick(args: argparse.Namespace, token: str | None) -> int:
    """--unlock (and the ignored --update). Only the run that owns the lease may do it."""
    worker = args.worker or os.environ.get("WORKER_ID") or (token and worker_slots.find_worker_by_token(token))
    worker = worker_state.worker_name(worker or None)
    if not token or not lease.is_held_by(worker, token):
        print(f"LEASE LOST: {worker} is not held by this token; nothing changed")
        return EXIT_LEASE_LOST
    try:
        if args.unlock:
            # The token is checked inside the same mutex section as the claim
            # write: a takeover between the fast-fail above and here cannot
            # let a stale run drop the new owner's claims (#3135 G1.2).
            worker_claims.release_finished(worker, token=token)
        return EXIT_RUN
    except worker_state.LeaseLost:
        print(f"LEASE LOST: {worker} no longer holds this tick; nothing changed")
        return EXIT_LEASE_LOST
    except GhError as e:
        sys.stderr.write(f"tick_gate GitHub CLI error: {e}\n")
        return EXIT_ERROR
    except (worker_state.StateFileCorrupt, TimeoutError, OSError) as e:
        sys.stderr.write(f"tick_gate state file error: {e}\n")
        return EXIT_ERROR
    finally:
        if args.unlock:
            if os.environ.get(lease.INHERITED_TOKEN_ENV) == token:
                print("LOCK KEPT (held by lease_run.py)")
            else:
                lease.release(worker, token)
                print("UNLOCKED")


def _gate(worker: str) -> tuple[int, str]:
    """RUN when there is any work for this slot; NOOP only when there is none."""
    if worker_slots.get_current(worker):
        return EXIT_RUN, "RUN (current work in progress)"
    orphans = [o for o in worker_slots.orphaned_slots() if o["worker"] != worker]
    if orphans:
        message = f"RUN (orphaned work: {orphans[0]['ref']} in {orphans[0]['worker']})"
        return EXIT_RUN, "\n".join([message, *(_orphan_line(o) for o in orphans)])
    item = next_item.next_item(worker)
    if item is None or item["kind"] == "none":
        return EXIT_NOOP, "NOOP (no PR needs the worker and no approved issue is free)"
    action = f" {item['action']}" if item.get("action") else ""
    return EXIT_RUN, f"RUN (next: {item['kind']} #{item['number']}{action})"


def _orphan_line(orphan: dict) -> str:
    renewed = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(orphan["lastRenewedAt"]))
    return f"ORPHANED {orphan['worker']} {orphan['ref']} branch={orphan.get('branch') or '-'} lastRenewed={renewed}"


def _lock_and_gate(args: argparse.Namespace) -> int:
    stopped = loop_base.gate_sync()
    if stopped is not None:
        return stopped

    requested = args.worker or os.environ.get("WORKER_ID")
    held = lease.inherited_lease(requested)
    if held is None:
        owner = worker_state.resolve_owner(args.pid, args.session)
        try:
            held = lease.acquire(owner, requested)
        except worker_slots.SlotBusy as e:
            print(f"BUSY reason={e.reason} ({e})")
            return EXIT_BUSY
    print(f"WORKER {held.worker}")
    print(f"TOKEN {held.token}")

    code = EXIT_ERROR
    try:
        code, message = _gate(held.worker)
        print(message)
        return code
    finally:
        # RUN hands the lease to the tick. Every other exit, including an
        # exception on its way out, must not leave the slot occupied.
        if code != EXIT_RUN and not held.inherited:
            lease.release(held.worker, held.token)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--worker",
        default=None,
        help="Worker slot (default: $WORKER_ID, else assigned on --lock)",
    )
    parser.add_argument("--update", action="store_true", help="Ignored; kept so older tick scripts still unlock")
    parser.add_argument("--lock", action="store_true", help="Take a slot and tick lock; prints WORKER and TOKEN")
    parser.add_argument("--unlock", action="store_true", help="End the tick: release its claims, lock, and slot")
    parser.add_argument("--renew", action="store_true", help="Extend the lease; exit 4 if this tick lost it")
    parser.add_argument("--force-unlock", action="store_true", help="Operator recovery: free --worker without proving ownership")
    parser.add_argument("--token", default=None, help="Tick token printed by --lock (default: $WORKER_LOOP_TOKEN)")
    parser.add_argument("--session", default=None, help="Stable session ID (default: $WORKER_LOOP_SESSION_ID, or detected)")
    parser.add_argument(
        "--pid",
        type=int,
        default=None,
        help="PID that lives as long as the agent session; auto-detected if omitted",
    )
    args = parser.parse_args()
    token = args.token or os.environ.get("WORKER_LOOP_TOKEN") or os.environ.get(lease.INHERITED_TOKEN_ENV)

    try:
        if args.force_unlock:
            if not args.worker:
                sys.exit("--force-unlock requires --worker")
            # #3031: the dead run's heartbeat must go before its slot record,
            # or it keeps renewing a lease nobody can see any more.
            lease_heartbeat.stop(args.worker)
            worker_slots.force_release_lease(args.worker)
            print(f"FORCE UNLOCKED {args.worker}")
            sys.exit(EXIT_RUN)

        if args.renew:
            worker = args.worker or os.environ.get("WORKER_ID") or (token and worker_slots.find_worker_by_token(token))
            if worker and token and lease.renew(worker, token):
                print(f"RENEWED {worker}")
                sys.exit(EXIT_RUN)
            print(f"LEASE LOST: {worker or 'this tick'} is not held by this token; stop working")
            sys.exit(EXIT_LEASE_LOST)

        if args.update or args.unlock:
            sys.exit(_finish_tick(args, token))

        if args.lock:
            sys.exit(_lock_and_gate(args))

        # Plain check: report without taking anything.
        worker = worker_state.worker_name(args.worker)
        if worker_slots.is_live(worker):
            print(f"BUSY reason=slot-held ({worker} belongs to a live run)")
            sys.exit(EXIT_BUSY)
        code, message = _gate(worker)
        print(message)
        sys.exit(code)

    except lease.HeartbeatFailed as e:
        # The tick would run on a lease nobody can renew; fail instead (#3135).
        sys.stderr.write(f"tick_gate heartbeat error: {e}\n")
        sys.exit(EXIT_ERROR)
    except GhError as e:
        sys.stderr.write(f"tick_gate GitHub CLI error: {e}\n")
        sys.exit(EXIT_ERROR)
    except worker_state.StateFileCorrupt as e:
        # Never write over a state file we failed to read (#2612).
        sys.stderr.write(f"tick_gate state file error: {e}\n")
        sys.exit(EXIT_ERROR)
    except Exception as e:
        sys.stderr.write(f"tick_gate unexpected error: {e}\n")
        sys.exit(EXIT_ERROR)


if __name__ == "__main__":
    main()
