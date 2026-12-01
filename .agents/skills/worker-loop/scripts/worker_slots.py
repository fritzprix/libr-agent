#!/usr/bin/env python3
"""The one slot record: `slots.json` holds every worker's lease, claims, and `current`.

One record per slot, one mutex (`slots.json.lock`), one liveness decider
(`worker_state.lease_is_live`) — #3135. A record has two kinds of fields:

  lease fields    owner/scope/host/pid/pidBound/pidStart/token/startedAt/
                  renewedAt/heartbeatPid/heartbeatStart — present only while a
                  run holds the slot; clearing them ends the lease.
  durable fields  `claims` (refs this slot took) and `current` (the work a
                  crash-resumed slot picks up first) — survive the lease.

A claim counts while its slot is live or the ref is that slot's `current`;
`worker_claims.load_claims` applies that filter. Release and renewal require
the token, so a run that lost its slot cannot disturb the next owner. Acquiring
a slot inherits the durable fields, which is how abandoned `current` work is
resumed in place. Only `lease_heartbeat.py` renews a live lease.
"""
from __future__ import annotations

import re
import time
from pathlib import Path

import worker_state
from worker_state import (
    MAX_AUTO_SLOTS,
    ORPHAN_AFTER_SECONDS,
    LeaseLost,
    Owner,
    exclusive,
    lease_expired,
    lease_is_live,
    read_json,
)

SLOT_NAME = re.compile(r"^worker(?:-\d+)?$")
REF_FORMAT = re.compile(r"^(issue|pr):\d+$")

# The fields that describe a held lease; clearing all of them ends it.
_LEASE_KEYS = (
    "owner", "scope", "host", "pid", "pidBound", "pidStart",
    "token", "startedAt", "renewedAt", "heartbeatPid", "heartbeatStart",
)


class SlotBusy(RuntimeError):
    """No slot for this tick. `reason` is one of:

    same-session: this session already has a tick running (duplicate tick)
    slot-held:    the requested slot belongs to another live run
    no-free-slot: every slot belongs to a live run
    """

    def __init__(self, reason: str, detail: str = ""):
        super().__init__(detail or reason)
        self.reason = reason


def slots_path() -> Path:
    return worker_state.state_root() / "slots.json"


def current_ref(record: dict) -> object:
    """The ref a record's `current` names; None when it names no ref."""
    current = record.get("current")
    return current.get("ref") if isinstance(current, dict) else current


def survives_without_lease(ref: str, current: object) -> bool:
    """Does the record's saved `current` still need this claim?"""
    if not current:
        return False
    named = current_ref({"current": current})
    # A `current` that names no ref cannot be matched: keep rather than guess.
    return named == ref or not (isinstance(named, str) and REF_FORMAT.match(named))


def _claims_current_needs(record: dict) -> dict:
    """Only the claims the record's `current` still needs (#3135 G1.1).

    Claims of a run that died without unlocking stay in the record but count
    nothing while the lease is dead. When a new tick takes the slot they would
    count again and block the worker that legitimately holds the claim now, so
    acquiring or fencing a slot keeps only what `current` needs — the job the
    old `reclaim_abandoned` pass did.
    """
    claims = record.get("claims") or {}
    return {
        ref: entry
        for ref, entry in claims.items()
        if survives_without_lease(ref, record.get("current"))
    }


def _lock_path(path: Path) -> Path:
    return path.with_name(path.name + ".lock")


def load_records(path: Path | None = None) -> dict:
    """Every slot record, migrating pre-#3135 state in first. A corrupt record
    file raises StateFileCorrupt: it is never rewritten over (#2612)."""
    path = path or slots_path()
    if path.is_file():
        return read_json(path)
    # No slots.json yet: it may still have legacy state to absorb. Once
    # migration runs it is done for good, whether or not it found anything.
    with exclusive(_lock_path(path)):
        _migrate_legacy(path)
    return read_json(path)


def update(fn, path: Path | None = None) -> object:
    """One read-modify-write of the record file inside the one mutex.

    `fn(records)` mutates the records in place; its return value is returned.
    """
    path = path or slots_path()
    with exclusive(_lock_path(path)):
        _migrate_legacy(path)
        records = read_json(path)
        result = fn(records)
        worker_state.atomic_write_json(path, records)
    return result


# --- migration: checkins.json + claims.json + tick.lock + state.json -> slots.json ---

def _merge_claim(record: dict, ref: str, entry: object) -> None:
    claims = record.setdefault("claims", {})
    claims.setdefault(ref, entry if isinstance(entry, dict) else {"at": 0})


def _migrate_legacy(path: Path) -> None:
    """Merge the pre-#3135 files into `path` once. Never drops a live claim or `current`.

    Runs inside the record mutex, only while `path` does not exist yet. Every
    legacy file is read and validated first: a corrupt one raises
    StateFileCorrupt before any write, so nothing is written and every legacy
    file — including the corrupt one — survives for the operator (#3135 G1.4,
    #2612). `shared.json` is merged under its own mutex, not the slots mutex,
    so a concurrent `scheduler add` cannot be lost. Once `slots.json` exists
    migration is done for good, and the absorbed legacy files are removed.
    """
    if path.is_file():
        return
    root = path.parent
    tick_locks = sorted(root.glob("*/tick.lock"))
    state_files = sorted(root.glob("*/state.json"))
    legacy_slots = read_json(root / "checkins.json")
    legacy_claims = read_json(root / "claims.json")
    if not legacy_slots and not legacy_claims and not tick_locks and not state_files:
        return  # nothing old to absorb; the first update() creates slots.json

    records: dict = {}
    for name, slot in legacy_slots.items():
        if isinstance(slot, dict):
            records[name] = {**slot, "claims": {}, "current": None}

    for lock in tick_locks:
        name = lock.parent.name
        # A corrupt tick.lock raises here: refusing to guess is safer than
        # deleting evidence of a lease we cannot read (G1.4).
        record = read_json(lock)
        if not isinstance(record, dict) or "token" not in record:
            continue
        held = records.setdefault(name, {"claims": {}, "current": None})
        if "token" in held:
            # Both existed: the slot record wins, except the later renewal time.
            if record.get("renewedAt", 0) > held.get("renewedAt", 0):
                held["renewedAt"] = record["renewedAt"]
            continue
        for key in _LEASE_KEYS:
            if key in record:
                held[key] = record[key]

    for ref, entry in legacy_claims.items():
        worker = entry.get("worker") if isinstance(entry, dict) else None
        if not worker or not isinstance(worker, str):
            continue  # names no worker: it could only block ticks
        held = records.setdefault(worker, {"claims": {}, "current": None})
        _merge_claim(held, ref, entry)

    schedulers = []
    for slot_state in state_files:
        name = slot_state.parent.name
        state = read_json(slot_state)  # corrupt here raises: nothing is written
        if state.get("current") is not None:
            records.setdefault(name, {"claims": {}, "current": None})["current"] = state["current"]
        if state.get("scheduler"):
            # Schedulers describe the repo, not a slot: they belong in shared.json.
            schedulers.append(state["scheduler"])

    # Everything read and validated: now the writes. shared.json gets its own
    # mutex so a concurrent `scheduler add`/`clear` is serialized against this
    # merge, not lost under the slots mutex (G1.4).
    if schedulers:
        shared = root / "shared.json"
        with exclusive(_lock_path(shared)):
            data = read_json(shared)
            entries = data.setdefault("schedulers", data.get("schedulers") or [])
            for scheduler in schedulers:
                if scheduler not in entries:
                    entries.append(scheduler)
            worker_state.atomic_write_json(shared, data)

    for name, record in list(records.items()):
        if not lease_is_live(record) and not record.get("claims") and not record.get("current"):
            del records[name]  # a dead lease nobody needs again
    worker_state.atomic_write_json(path, records)

    for stale in [root / "checkins.json", root / "claims.json", *tick_locks,
                  *root.glob("*/tick.lock.guard"), *state_files]:
        stale.unlink(missing_ok=True)


# --- lease primitives ----------------------------------------------------------

def lease_fields(record: dict | None) -> dict:
    """The lease fields of a record; {} for a durable-only record."""
    return {k: record[k] for k in _LEASE_KEYS if record and k in record} if record else {}


def is_live(name: str, records: dict | None = None) -> bool:
    return lease_is_live((records if records is not None else load_records()).get(name))


def token_holds(record: dict | None, token: str) -> bool:
    """Does `token` own this record's lease? An expired lease is lost: its old
    token owns nothing, so it cannot renew, check, or write (#3135)."""
    return bool(record) and record.get("token") == token and lease_is_live(record)


def holds_token(worker: str, token: str, path: Path | None = None) -> bool:
    return token_holds(load_records(path).get(worker), token)


def get_current(worker: str, path: Path | None = None) -> object:
    return (load_records(path).get(worker) or {}).get("current")


def set_current(worker: str, current: dict | None, path: Path | None = None, token: str | None = None) -> None:
    """Set or clear (None) the work a slot resumes after a crash, under the one mutex.

    With `token`, the ownership check runs inside the same mutex section as
    the write: a takeover that lands between an outside check and here cannot
    let a stale run touch the new owner's record (#3135 G1.2). Raises
    `LeaseLost` when the token no longer holds the slot.
    """
    def _set(records: dict) -> None:
        record = records.setdefault(worker, {})
        if token is not None and not token_holds(record, token):
            raise LeaseLost(f"{worker} no longer holds this tick")
        if current is None:
            record.pop("current", None)
        else:
            record["current"] = current
    update(_set, path)


def iter_slot_names(existing: dict | None = None) -> list[str]:
    """Ordered slot names: worker, worker-2, worker-3, ..."""
    names = ["worker"] + [f"worker-{n}" for n in range(2, MAX_AUTO_SLOTS + 1)]
    if existing:
        names.extend(sorted(k for k in existing if SLOT_NAME.match(k) and k not in names))
    return names


def _new_lease(owner: Owner, token: str, old: dict) -> dict:
    """This tick's lease fields, over the record's durable fields.

    Claims the record's `current` does not need are dropped here: they
    belonged to a run that died on this slot, and a new live lease must not
    resurrect them and block the worker that legitimately holds the claim
    now (#3135 G1.1).
    """
    now = int(time.time())
    record = {k: v for k, v in old.items() if k not in _LEASE_KEYS}
    kept_claims = _claims_current_needs(record)
    if kept_claims:
        record["claims"] = kept_claims
    else:
        record.pop("claims", None)
    record.update(owner.record())
    record["token"] = token
    record["startedAt"] = now
    record["renewedAt"] = now
    return record


def acquire_slot(
    owner: Owner,
    token: str,
    requested: str | None = None,
    exclude: set[str] | None = None,
    path: Path | None = None,
) -> str:
    """Give this tick a slot, or raise SlotBusy. Durable fields carry over."""
    def _acquire(records: dict) -> str:
        chosen = None
        if owner.scope == "session":
            for name, record in records.items():
                if record.get("owner") != owner.id or not lease_is_live(record):
                    continue
                if requested and name != requested:
                    continue  # pinning another slot is how one session runs two workers
                if not lease_expired(record):
                    raise SlotBusy("same-session", f"this session's tick is running in {name}")
                chosen = name  # our own abandoned tick: take it back with a new token
                break
        if chosen is None and requested:
            chosen = worker_state.worker_name(requested)
            if lease_is_live(records.get(chosen)):
                raise SlotBusy("slot-held", f"{chosen} belongs to {records[chosen].get('owner')}")
        if chosen is None:
            chosen = _pick_free_slot(records, exclude or set())
        records[chosen] = _new_lease(owner, token, records.get(chosen) or {})
        return chosen

    return update(_acquire, path)


def _pick_free_slot(records: dict, exclude: set[str]) -> str:
    """First free slot, preferring one whose `current` work waits to be resumed.

    Otherwise a solo session always gets `worker`, and work left in `worker-2`
    would never be picked up again.
    """
    free = [
        name for name in iter_slot_names(records)
        if name not in exclude and not lease_is_live(records.get(name))
    ]
    for name in free:
        if records.get(name, {}).get("current"):
            return name
    if not free:
        raise SlotBusy("no-free-slot", f"all {MAX_AUTO_SLOTS} slots belong to live runs")
    return free[0]


def renew_lease(worker: str, token: str, path: Path | None = None) -> bool:
    """Extend the lease. False means this token does not hold the slot, or the
    lease expired: an expired lease never becomes live again.

    Only `lease_heartbeat.py` calls this while a tick runs.
    """
    def _renew(records: dict) -> bool:
        record = records.get(worker)
        if not token_holds(record, token):
            return False
        record["renewedAt"] = int(time.time())
        return True
    return update(_renew, path)


def _clear_lease(record: dict) -> dict:
    """Drop the lease fields; the durable fields decide whether the record stays."""
    for key in _LEASE_KEYS:
        record.pop(key, None)
    return record if (record.get("claims") or record.get("current")) else None


def release_lease(worker: str, token: str, path: Path | None = None) -> bool:
    """End the lease if `token` still owns it; keep `current` and its claims."""
    def _release(records: dict) -> bool:
        record = records.get(worker)
        if not record or record.get("token") != token:
            return False
        cleared = _clear_lease(record)
        if cleared is None:
            del records[worker]
        else:
            records[worker] = cleared
        return True
    return update(_release, path)


def force_release_lease(worker: str, path: Path | None = None) -> None:
    """Operator recovery only: end a lease without proving ownership."""
    def _force(records: dict) -> None:
        record = records.get(worker)
        if record is None:
            return
        cleared = _clear_lease(record)
        if cleared is None:
            del records[worker]
        else:
            records[worker] = cleared
    update(_force, path)


def set_heartbeat_pid(
    worker: str, token: str, pid: int | None, path: Path | None = None
) -> bool:
    """Record (or clear) the lease heartbeat's PID on the slot record (#3031).

    The token check keeps a run that lost its slot from touching the new
    owner's record; `None` removes the fields. The process start time is
    recorded with the PID: a PID alone can be reused by an unrelated process,
    and the stop path must not signal one it did not start (#3031 G1.3).
    """
    def _set(records: dict) -> bool:
        record = records.get(worker)
        if not record or record.get("token") != token:
            return False
        if pid is None:
            record.pop("heartbeatPid", None)
            record.pop("heartbeatStart", None)
        else:
            record["heartbeatPid"] = int(pid)
            start = worker_state.pid_start(int(pid))
            if start:
                record["heartbeatStart"] = start
            else:
                record.pop("heartbeatStart", None)
        return True
    return update(_set, path)


def find_worker_by_token(token: str, path: Path | None = None) -> str | None:
    for name, record in load_records(path).items():
        if isinstance(record, dict) and record.get("token") == token:
            return name
    return None


def live_workers(path: Path | None = None) -> set[str]:
    return {name for name, record in load_records(path).items() if lease_is_live(record)}


# --- orphaned slots and takeover -----------------------------------------------

def orphan_after_seconds() -> int:
    """How long a dead slot must stay silent before its work may be taken over."""
    import os

    raw = os.environ.get("WORKER_LOOP_ORPHAN_SECONDS", "").strip()
    if not raw:
        return ORPHAN_AFTER_SECONDS
    try:
        seconds = int(raw)
    except ValueError:
        raise ValueError(f"WORKER_LOOP_ORPHAN_SECONDS must be a whole number of seconds, got {raw!r}") from None
    if seconds <= 0:
        raise ValueError(f"WORKER_LOOP_ORPHAN_SECONDS must be positive, got {seconds}")
    return seconds


ORPHAN_AFTER_ENV = "WORKER_LOOP_ORPHAN_SECONDS"
DEFAULT_ORPHAN_AFTER_SECONDS = ORPHAN_AFTER_SECONDS


def _orphan(name: str, record: object, threshold: int, now: float) -> dict | None:
    """The orphan entry for this record, or None when its work is not abandoned.

    Orphaned: the lease fields are still there (the run never unlocked), the
    lease is not live, the run has been silent for longer than `threshold`, and
    it left `current` work. A slot that unlocked cleanly has no lease fields;
    `_pick_free_slot` already hands its `current` to the next run.
    """
    if not isinstance(record, dict) or not record.get("token") or lease_is_live(record):
        return None
    renewed_at = worker_state.lease_renewed_at(record)
    if now - renewed_at <= threshold:
        return None
    current = record.get("current")
    if not isinstance(current, dict) or not current.get("ref"):
        return None
    return {
        "worker": name,
        "ref": current["ref"],
        "branch": current.get("branch"),
        "lastRenewedAt": int(renewed_at),
    }


def orphaned_slots(threshold: int | None = None, path: Path | None = None) -> list[dict]:
    """Every slot whose run died with `current` work, oldest first."""
    threshold = orphan_after_seconds() if threshold is None else threshold
    now = time.time()
    found = [
        entry
        for name, record in load_records(path).items()
        if (entry := _orphan(name, record, threshold, now)) is not None
    ]
    return sorted(found, key=lambda entry: entry["lastRenewedAt"])


def fence_orphan(
    name: str, taker: str, taker_token: str, threshold: int | None = None, path: Path | None = None
) -> dict | None:
    """Hand an orphaned slot to `taker` for the duration of a takeover.

    The dead run's lease is replaced by a handoff lease that only the taker
    knows, so the dead run can never renew the slot and no new tick can acquire
    it (and its `current`) until the taker calls `end_handoff`. Return the
    orphan entry plus `handoffToken` and `orphanRecord`, or None when the slot
    is no longer orphaned (it came back, was cleaned up, or another run fenced
    it first). The check and the swap happen under the record mutex, so exactly
    one caller wins.
    """
    threshold = orphan_after_seconds() if threshold is None else threshold
    handoff_token = f"{taker_token}:handoff"

    def _fence(records: dict) -> dict | None:
        record = records.get(name)
        entry = _orphan(name, record, threshold, time.time())
        if entry is None:
            return None
        now = int(time.time())
        orphan_record = {**record, "token": handoff_token}
        handed = {k: v for k, v in record.items() if k not in _LEASE_KEYS}
        kept_claims = _claims_current_needs(handed)
        if kept_claims:
            handed["claims"] = kept_claims
        else:
            handed.pop("claims", None)
        records[name] = {
            **handed,
            "owner": f"handoff:{taker}", "scope": "handoff", "host": record.get("host"),
            "token": handoff_token, "startedAt": now, "renewedAt": now,
        }
        return {**entry, "handoffToken": handoff_token, "orphanRecord": orphan_record}

    return update(_fence, path)


def end_handoff(name: str, fenced: dict, handed_over: bool, path: Path | None = None) -> None:
    """Finish a takeover started by `fence_orphan`.

    Handed over: free the slot. Otherwise put the orphan record back (with a
    token the dead run does not have), so `orphaned_slots` reports the work
    again instead of losing it.
    """
    def _end(records: dict) -> None:
        if (records.get(name) or {}).get("token") != fenced["handoffToken"]:
            return
        if handed_over:
            records.pop(name, None)
        else:
            records[name] = fenced["orphanRecord"]
    update(_end, path)
