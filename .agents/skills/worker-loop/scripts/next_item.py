#!/usr/bin/env python3
"""Print the next item this worker should do, as one JSON object.

1. The oldest open PR of mine whose `nextAction` is worker work
   (`pr_status.WORK_ACTIONS`): `{"kind": "pr", "number": N, "action": "..."}`.
2. Else the first free `approved` issue (`issue_candidates`):
   `{"kind": "issue", "number": N, "ownerAnswer": ...}`.
3. Else `{"kind": "none"}`.

A PR or issue that waits on the owner, a blocker, CI, or a review is skipped,
so the next item comes back instead. Items claimed by other workers are skipped.
Exit 0 on success, 3 on a GitHub error.
"""
from __future__ import annotations

import argparse
import json
import sys

import issue_candidates
import pr_status
import worker_state


def next_item(worker: str) -> dict | None:
    for pr in pr_status.pr_summaries(worker):
        if pr["nextAction"] in pr_status.WORK_ACTIONS:
            return {"kind": "pr", "number": pr["number"], "action": pr["nextAction"], "url": pr["url"]}
    candidates, _ = issue_candidates.list_candidates(worker)
    if candidates:
        first = candidates[0]
        return {"kind": "issue", "number": first["number"], "ownerAnswer": first["ownerAnswer"], "url": first["url"]}
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", default=None, help="Worker name (default: $WORKER_ID or 'worker')")
    args = parser.parse_args()
    try:
        item = next_item(worker_state.worker_name(args.worker))
    except issue_candidates.GhError as e:
        sys.stderr.write(f"next_item GitHub CLI error: {e}\n")
        return 3
    print(json.dumps(item or {"kind": "none"}, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
