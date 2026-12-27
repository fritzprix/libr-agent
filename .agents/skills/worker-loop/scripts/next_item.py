#!/usr/bin/env python3
"""Print the next item this worker should do, as one JSON object.

1. The oldest open PR of mine whose action (`loop-shared/scripts/pr_state.py`)
   is a worker action (`fix-ci`, `address-gatekeeper`, `resolve-conflict`), that
   no other worker claimed, and whose head branch no other slot holds
   checked out: `{"kind": "pr", "number": N, "action": "...", ...}`.
2. Else the first free `approved` issue (`issue_candidates`):
   `{"kind": "issue", "number": N, "ownerAnswer": ...}`.
3. Else `{"kind": "none"}`.

A PR whose lookup failed is listed under `errors` and skipped this tick. A PR
whose head branch is checked out in another slot's worktree that `switch`
would refuse (`BRANCH BUSY`: that slot is live or resumes `current`) is listed
under `skipped` with the reason, so an occupied branch is not re-dispatched
into a dead end (#3823).
Exit 0 on success, 3 on a lookup error (GitHub or worktree) that affects the
whole queue.
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "loop-shared" / "scripts"))

import issue_candidates  # noqa: E402
import pr_state  # noqa: E402
import worker_claims  # noqa: E402
import worker_state  # noqa: E402
import worker_worktree  # noqa: E402

PR_KEYS = ("number", "action", "reason", "head", "headSha", "base", "ciFailing", "url")


def next_item(worker: str, entries: list[dict] | None = None, busy: dict[str, str] | None = None) -> dict | None:
    entries = pr_state.queue() if entries is None else entries
    errors = [{"number": e["number"], "reason": e["reason"]} for e in entries if e["action"] == "error"]
    if busy is None:
        busy = worker_worktree.busy_branches(worker)
    claims = worker_claims.load_claims()
    skipped: list[dict] = []
    entry = None
    for e in entries:
        if e["action"] not in pr_state.WORKER_ACTIONS:
            continue
        if worker_claims.claimed_by_other(claims, f"pr:{e['number']}", worker):
            continue
        slot = busy.get(e.get("head") or "")
        if slot:
            skipped.append({"number": e["number"], "head": e.get("head"), "slot": slot,
                            "reason": f"head branch {e.get('head')} is checked out in {slot}'s worktree"})
            continue
        entry = e
        break
    extras = {}
    if errors:
        extras["errors"] = errors
    if skipped:
        extras["skipped"] = skipped
    if entry:
        return {"kind": "pr", **{k: entry[k] for k in PR_KEYS}, **extras}
    candidates, _ = issue_candidates.list_candidates(worker)
    if not candidates:
        return {"kind": "none", **extras} if extras else None
    first = candidates[0]
    return {"kind": "issue", "number": first["number"], "ownerAnswer": first["ownerAnswer"],
            "url": first["url"], **extras}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", default=None, help="Worker name (default: $WORKER_ID or 'worker')")
    args = parser.parse_args()
    try:
        item = next_item(worker_state.worker_name(args.worker))
    except (pr_state.GhError, worker_worktree.WorktreeError, json.JSONDecodeError) as e:
        sys.stderr.write(f"next_item lookup error: {e}\n")
        return 3
    print(json.dumps(item or {"kind": "none"}, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
