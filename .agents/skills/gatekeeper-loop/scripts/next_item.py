#!/usr/bin/env python3
"""Print the next item the gatekeeper should do, as one JSON object. Read-only.

1. The oldest open PR of mine whose action (`loop-shared/scripts/pr_state.py`)
   is a gatekeeper action (`review`, `escalate`):
   `{"kind": "pr", "number": N, "action": "...", ...}`.
2. Else the oldest open issue without `validated`, `rejected`, or `approved`:
   `{"kind": "issue", "number": N}`.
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

import issue_validation  # noqa: E402
import pr_state  # noqa: E402

PR_KEYS = ("number", "action", "reason", "round", "headSha", "reviewedHead", "base", "ciRan", "ciFailing", "url")


def next_item(entries: list[dict]) -> dict:
    errors = [{"number": e["number"], "reason": e["reason"]} for e in entries if e["action"] == "error"]
    entry = next((e for e in entries if e["action"] in pr_state.GATEKEEPER_ACTIONS), None)
    if entry:
        item = {"kind": "pr", **{k: entry[k] for k in PR_KEYS}}
    else:
        issue = issue_validation.next_issue()
        item = {"kind": "issue", "number": issue["number"], "title": issue["title"]} if issue else {"kind": "none"}
    return {**item, "errors": errors} if errors else item


def main() -> int:
    argparse.ArgumentParser(description=__doc__).parse_args()
    try:
        item = next_item(pr_state.queue())
    except (pr_state.GhError, issue_validation.GhError, json.JSONDecodeError) as e:
        sys.stderr.write(f"next_item GitHub CLI error: {e}\n")
        return 3
    print(json.dumps(item, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
