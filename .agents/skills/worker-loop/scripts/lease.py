#!/usr/bin/env python3
"""One tick's lease: its slot record, and the token that proves it.

One record, one mutex, one liveness decider (#3135): acquiring a slot writes
the lease fields into that slot's record in `slots.json`; renewal and release
compare the token, so a run that lost its slot can neither extend it nor free
the next owner's. Renewal is also the ownership check that fences destructive
git operations and pushes, because a renewed lease cannot be taken over during
the operation it protects.

While a tick runs, only `lease_heartbeat.py` renews. A heartbeat that fails to
start means the lease would die mid-tick with nobody able to extend it, so
`acquire` releases the slot and raises instead of handing out a dying lease.
"""
from __future__ import annotations

import os
import uuid
from dataclasses import dataclass

import lease_heartbeat
import worker_slots
from worker_state import Owner

# Set by a wrapper (lease_run.py --acquire) for the command it runs. The wrapper
# owns the lease; `--lock` and `--unlock` inside that command leave it in place.
INHERITED_TOKEN_ENV = "WORKER_LOOP_INHERITED_TOKEN"


class HeartbeatFailed(RuntimeError):
    """The lease could not be kept renewed; the tick must not start on it."""


@dataclass(frozen=True)
class Lease:
    worker: str
    token: str
    inherited: bool = False


def inherited_lease(requested: str | None) -> Lease | None:
    """The wrapper's lease if this process runs under it. A leftover or mismatched
    variable matches nothing, so that caller sees a normal lock."""
    token = os.environ.get(INHERITED_TOKEN_ENV)
    if not token:
        return None
    worker = requested or worker_slots.find_worker_by_token(token)
    if worker and is_held_by(worker, token):
        return Lease(worker, token, inherited=True)
    return None


def acquire(owner: Owner, requested: str | None = None) -> Lease:
    """Take a slot for this tick, or raise SlotBusy.

    On success the slot's heartbeat is running: a heartbeat that cannot start
    releases the slot and raises HeartbeatFailed (#3135 — a lease nobody can
    renew is worse than no lease at all).
    """
    token = uuid.uuid4().hex
    # One record: a chosen slot is the tick's the moment it is written, so
    # there is no second record to retry past and no half-held state to undo.
    worker = worker_slots.acquire_slot(owner, token, requested)
    try:
        started = lease_heartbeat.start(worker, token, owner.pid)
    except Exception as e:
        # Any failure, not just OSError: a slot whose only renewer never
        # started must never stay held (#3135 G1.3).
        worker_slots.release_lease(worker, token)
        raise HeartbeatFailed(f"heartbeat for {worker} did not start: {e}") from e
    if started is None:
        # `start` reports a failed recording by returning None; the lease
        # would die mid-tick with nobody able to renew it (#3135 G1.3).
        worker_slots.release_lease(worker, token)
        raise HeartbeatFailed(f"heartbeat for {worker} could not be recorded on the slot")
    return Lease(worker, token)


def is_held_by(worker: str, token: str) -> bool:
    return worker_slots.holds_token(worker, token)


def renew(worker: str, token: str) -> bool:
    """Extend the lease. False means it is lost: stop working."""
    return worker_slots.renew_lease(worker, token)


def release(worker: str, token: str) -> None:
    """End the lease: stop its heartbeat, then free the slot's lease fields.

    The stop is scoped to `token`. `release_lease` is already a no-op for a
    stale token; stopping the recorded PID regardless would take down the
    heartbeat of the run that now owns the slot (#3031 G1.4).
    """
    lease_heartbeat.stop(worker, token)
    worker_slots.release_lease(worker, token)
