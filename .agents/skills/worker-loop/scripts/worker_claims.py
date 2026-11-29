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

import re
import time
from pathlib import Path

import worker_slots
from worker_state import lease_is_live

REF_FORMAT = re.compile(r"^(issue|pr):\d+$")


def claims_path() -> Path:
    """The one record file; kept as the name callers pass to path parameters."""
    return worker_slots.slots_path()


def current_ref(record: dict) -> object:
    """The ref a record's `current` names; None when it names no ref."""
    current = record.get("current")
    return current.get("ref") if isinstance(current, dict) else current


def _survives_without_lease(ref: str, current: object) -> bool:
    """Does the record's saved `current` still need this claim?"""
    if not current:
        return False
    named = current_ref({"current": current})
    # A `current` that names no ref cannot be matched: keep rather than guess.
    return named == ref or not (isinstance(named, str) and REF_FORMAT.match(named))


def _claim_counts(ref: str, record: dict) -> bool:
    """Does this record's claim on `ref` still count?

    While the slot is live, or the ref is its `current`.
    """
    return lease_is_live(record) or _survives_without_lease(ref, record.get("current"))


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


def claim(worker: str, ref: str, path: Path | None = None) -> str | None:
    """Claim `ref` for `worker`. Returns None on success, else the worker holding it."""
    if not REF_FORMAT.match(ref):
        raise ValueError(f"invalid ref: {ref!r} (expected issue:N or pr:N)")

    def _claim(records: dict) -> str | None:
        for holder, record in records.items():
            if holder == worker or not isinstance(record, dict):
                continue
            entry = record.get("claims") or {}
            if ref in entry and _claim_counts(ref, record):
                return holder
        record = records.setdefault(worker, {})
        record.setdefault("claims", {})[ref] = {"at": int(time.time())}
        return None

    return worker_slots.update(_claim, path)


def transfer(ref: str, from_worker: str, to_worker: str, path: Path | None = None) -> str | None:
    """Move `ref` from an orphaned worker to `to_worker`.

    Returns None on success, else the third worker holding it. An unclaimed ref
    is claimed for `to_worker`.
    """
    def _transfer(records: dict) -> str | None:
        for holder, record in records.items():
            if holder in (from_worker, to_worker) or not isinstance(record, dict):
                continue
            entry = record.get("claims") or {}
            if ref in entry and _claim_counts(ref, record):
                return holder
        (records.get(from_worker) or {}).get("claims", {}).pop(ref, None)
        record = records.setdefault(to_worker, {})
        record.setdefault("claims", {})[ref] = {"at": int(time.time())}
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


def release_finished(worker: str, path: Path | None = None) -> list[str]:
    """End of tick: drop this worker's claims that its `current` does not need."""
    def _finish(records: dict) -> list[str]:
        record = records.get(worker)
        entry = (record or {}).get("claims") or {}
        if not record or not entry:
            return []
        dropped = [ref for ref in list(entry) if not _survives_without_lease(ref, record.get("current"))]
        for ref in dropped:
            del entry[ref]
        return dropped

    return worker_slots.update(_finish, path)
