#!/usr/bin/env python3
"""Print the next item this worker should do, as one JSON object.

1. The oldest open PR of mine whose action (`loop-shared/scripts/pr_state.py`)
   is a worker action (`fix-ci`, `address-gatekeeper`, `resolve-conflict`) and that no
   other worker claimed: `{"kind": "pr", "number": N, "action": "...", ...}`.
2. Else the first free `approved` issue (`issue_candidates`):
   `{"kind": "issue", "number": N, "ownerAnswer": ...}`.
3. Else `{"kind": "none"}`.

A PR whose lookup failed is listed under `errors` and skipped this tick.
Exit 0 on success, 3 on a GitHub error that affects the whole queue.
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

PR_KEYS = ("number", "action", "reason", "head", "headSha", "base", "ciFailing", "url")


def next_item(worker: str, entries: list[dict] | None = None) -> dict | None:
    entries = pr_state.queue() if entries is None else entries
    errors = [{"number": e["number"], "reason": e["reason"]} for e in entries if e["action"] == "error"]
    claims = worker_claims.load_claims()
    entry = next((e for e in entries if e["action"] in pr_state.WORKER_ACTIONS
                  and not worker_claims.claimed_by_other(claims, f"pr:{e['number']}", worker)), None)
    if entry:
        item = {"kind": "pr", **{k: entry[k] for k in PR_KEYS}}
    else:
        candidates, _ = issue_candidates.list_candidates(worker)
        if not candidates:
            return {"kind": "none", "errors": errors} if errors else None
        first = candidates[0]
        item = {"kind": "issue", "number": first["number"], "ownerAnswer": first["ownerAnswer"], "url": first["url"]}
    return {**item, "errors": errors} if errors else item


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", default=None, help="Worker name (default: $WORKER_ID or 'worker')")
    args = parser.parse_args()
    try:
        item = next_item(worker_state.worker_name(args.worker))
    except (pr_state.GhError, json.JSONDecodeError) as e:
        sys.stderr.write(f"next_item GitHub CLI error: {e}\n")
        return 3
    print(json.dumps(item or {"kind": "none"}, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
