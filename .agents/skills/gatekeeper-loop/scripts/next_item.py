#!/usr/bin/env python3
"""Print the next item the gatekeeper should do, as one JSON object. Read-only.

1. The oldest open PR of mine whose `action` (`review_queue.py`) is `review`,
   `approve`, or `escalate`: `{"kind": "pr", "number": N, "action": "..."}`.
2. Else, when no PR needs the gatekeeper, the oldest `auto:producer` issue
   without `validated` or `rejected` (`issue_validation.py next`):
   `{"kind": "issue", "number": N}`.
3. Else `{"kind": "none"}`.

A PR whose lookup failed (`action: error`) is skipped and listed under
`errors`, so one GitHub failure never stops the tick.
Exit 0 on success, 3 on a GitHub error that affects the whole queue.
"""
from __future__ import annotations

import argparse
import json
import sys

import issue_validation
import review_queue


def next_item(entries: list[dict]) -> dict:
    errors = [{"number": e["number"], "reason": e["reason"]} for e in entries if e["action"] == "error"]
    for entry in entries:
        if entry["action"] in review_queue.ACT_ACTIONS:
            item = {"kind": "pr", **{k: entry[k] for k in (
                "number", "action", "reason", "round", "headSha", "reviewedHead", "base", "loopSkill", "url")}}
            return {**item, "errors": errors} if errors else item
    issue = issue_validation.next_issue()
    item = {"kind": "issue", "number": issue["number"], "title": issue["title"]} if issue else {"kind": "none"}
    return {**item, "errors": errors} if errors else item


def main() -> int:
    argparse.ArgumentParser(description=__doc__).parse_args()
    try:
        item = next_item(review_queue.queue())
    except (review_queue.GhError, issue_validation.GhError, json.JSONDecodeError) as e:
        sys.stderr.write(f"next_item GitHub CLI error: {e}\n")
        return 3
    print(json.dumps(item, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
