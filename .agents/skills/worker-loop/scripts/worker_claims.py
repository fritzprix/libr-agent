#!/usr/bin/env python3
"""Item claims: which worker is working on `issue:N` or `pr:N`.

Claims live inside each slot's record in `slots.json` (#3135); this module is
the view and the edits. A claim counts while its slot is live or its ref is
that slot's `current` — the one read-time filter below decides, so a crashed
worker's claim is invisible at once and needs no separate reclaim pass. Unlock
releases the worker's claims except the ref in its `current`, which stays
claimed until that work is resumed and turned into a PR. Every edit happens
inside the record mutex, together with `set-current`, so a claim decision and
`set-current` cannot race.
"""
from __future__ import annotations

import time
from pathlib import Path

import worker_slots
from worker_slots import REF_FORMAT, current_ref, survives_without_lease
from worker_state import LeaseLost, lease_is_live

# The ref format and the survival rules live in worker_slots (#3135 G1.1):
# both the claim view and slot acquisition need them, and only the record
# mutex holder may decide what survives a takeover. Re-exported here for the
# callers that reached them through this module.
__all__ = ["REF_FORMAT", "current_ref", "claims_path", "load_claims", "claim",
           "transfer", "purge_dead_claims", "release", "claimed_by_other", "release_finished"]


def claims_path() -> Path:
    """The one record file; kept as the name callers pass to path parameters."""
    return worker_slots.slots_path()


def _claim_counts(ref: str, record: dict) -> bool:
    """Does this record's claim on `ref` still count?

    While the slot is live, or the ref is its `current`.
    """
    return lease_is_live(record) or survives_without_lease(ref, record.get("current"))


def _valid_entries(records: dict) -> dict:
    """The read-time filter: every claim that counts, as ref -> {worker, at}."""
    claims = {}
    for worker, record in records.items():
        if not isinstance(record, dict):
            continue
        for ref, entry in (record.get("claims") or {}).items():
            if isinstance(entry, dict) and _claim_counts(ref, record):
                claims[ref] = {"worker": worker, "at": entry.get("at")}
    return claims


def load_claims(path: Path | None = None) -> dict:
    return _valid_entries(worker_slots.load_records(path))


def purge_dead_claims(records: dict, ref: str, holder: str) -> None:
    """Delete other slots' dead claims on `ref` before granting it (G1.1, round 2).

    A dead claim counts nothing until its lease is renewed again, and a
    stalled or suspended heartbeat can still renew an expired lease. If the
    dead claim stayed, that renewal would resurrect it and block the worker
    that legitimately holds the grant now. A claim that counts — a live
    holder's, or one kept by its record's `current` — is never touched: the
    caller has already refused the grant for it.
    """
    for other, record in records.items():
        if other == holder or not isinstance(record, dict):
            continue
        entry = record.get("claims") or {}
        if ref in entry and not _claim_counts(ref, record):
            del entry[ref]
            if not entry:
                record.pop("claims", None)


def claim(worker: str, ref: str, path: Path | None = None, token: str | None = None) -> str | None:
    """Claim `ref` for `worker`. Returns None on success, else the worker holding it.

    With `token`, the ownership check runs inside the same mutex section as
    the write: a takeover between an outside check and here cannot let a
    stale run claim on the new owner's record (#3135 G1.2). Raises
    `LeaseLost` when the token no longer holds the slot.
    """
    if not REF_FORMAT.match(ref):
        raise ValueError(f"invalid ref: {ref!r} (expected issue:N or pr:N)")

    def _claim(records: dict) -> str | None:
        if token is not None:
            record = records.get(worker)
            if not record or record.get("token") != token:
                raise LeaseLost(f"{worker} no longer holds this tick")
        for holder, record in records.items():
            if holder == worker or not isinstance(record, dict):
                continue
            entry = record.get("claims") or {}
            if ref in entry and _claim_counts(ref, record):
                return holder
        # Granting: dead claims on this ref cannot survive the grant, or a
        # later renewal of the dead lease would resurrect them (G1.1, round 2).
        purge_dead_claims(records, ref, worker)
        record = records.setdefault(worker, {})
        record.setdefault("claims", {})[ref] = {"at": int(time.time())}
        return None

    return worker_slots.update(_claim, path)


def transfer(
    ref: str, from_worker: str, to_worker: str, path: Path | None = None,
    taker_token: str | None = None, handoff_token: str | None = None,
    current: dict | None = None,
) -> str | None:
    """Move `ref` from an orphaned worker to `to_worker`.

    Returns None on success, else the third worker holding it. An unclaimed ref
    is claimed for `to_worker`. Dead claims the grant passes over are deleted
    here, so a later renewal cannot resurrect them (G1.1, round 2).

    A takeover must not let a taker whose slot was taken — or whose handoff was
    fenced again — write on another run's records after its long git steps
    (G1.2, round 2). With both tokens, the taker's lease and the handoff lease
    are checked inside this one mutex section, together with every write of the
    hand-over: the grant, the dead slot's claim, and both `current`s (`current`
    is the taker's new `current`; the dead slot's is cleared). Raises
    `LeaseLost` when either token no longer holds.
    """
    def _transfer(records: dict) -> str | None:
        if taker_token is not None or handoff_token is not None:
            taker = records.get(to_worker)
            if taker_token is not None and (not taker or taker.get("token") != taker_token):
                raise LeaseLost(f"{to_worker} no longer holds this tick")
            if handoff_token is not None and (records.get(from_worker) or {}).get("token") != handoff_token:
                raise LeaseLost(f"the handoff of {from_worker} is no longer this run's")
        for holder, record in records.items():
            if holder in (from_worker, to_worker) or not isinstance(record, dict):
                continue
            entry = record.get("claims") or {}
            if ref in entry and _claim_counts(ref, record):
                return holder
        purge_dead_claims(records, ref, to_worker)
        (records.get(from_worker) or {}).get("claims", {}).pop(ref, None)
        record = records.setdefault(to_worker, {})
        record.setdefault("claims", {})[ref] = {"at": int(time.time())}
        if taker_token is not None:
            # The whole hand-over in this one section: a fenced taker cannot
            # land `current` on the new owner's record either.
            record["current"] = current
            records.get(from_worker, {}).pop("current", None)
        return None

    return worker_slots.update(_transfer, path)


def release(worker: str, ref: str, path: Path | None = None) -> bool:
    """Release `ref` if `worker` holds it. Returns True when a claim was removed."""
    def _release(records: dict) -> bool:
        entry = (records.get(worker) or {}).get("claims") or {}
        if ref not in entry:
            return False
        del entry[ref]
        return True

    return worker_slots.update(_release, path)


def claimed_by_other(claims: dict, ref: str, worker: str) -> str | None:
    holder = (claims.get(ref) or {}).get("worker")
    return holder if holder and holder != worker else None


def release_finished(worker: str, path: Path | None = None, token: str | None = None) -> list[str]:
    """End of tick: drop this worker's claims that its `current` does not need.

    With `token`, the ownership check runs inside the same mutex section as
    the write, so a stale run cannot drop the new owner's claims (#3135 G1.2).
    Raises `LeaseLost` when the token no longer holds the slot.
    """
    def _finish(records: dict) -> list[str]:
        record = records.get(worker)
        if token is not None and (not record or record.get("token") != token):
            raise LeaseLost(f"{worker} no longer holds this tick")
        entry = (record or {}).get("claims") or {}
        if not record or not entry:
            return []
        dropped = [ref for ref in list(entry) if not survives_without_lease(ref, record.get("current"))]
        for ref in dropped:
            del entry[ref]
        return dropped

    return worker_slots.update(_finish, path)
