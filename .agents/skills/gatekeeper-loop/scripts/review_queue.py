#!/usr/bin/env python3
"""Gatekeeper view of my open PRs: one JSON entry per PR. Read-only.

This script never writes to GitHub. The gatekeeper changes labels and posts
verdicts itself, when it acts on an entry.

`action` is one of:
  review      Review the code now: never reviewed, new head, base changed, a
              worker response to the last verdict, or an owner comment after the
              last gatekeeper marker.
  approve     A `clean` marker exists for the head and every head check passed
              after it. Post `approve` without a new code review.
  escalate    The worker declined the same `G` item twice. Post `escalate`.
  wait-ci     Clean at the head; CI did not finish after the clean marker.
  wait-worker Changes requested and not answered, a merge conflict, or failing CI.
  wait-owner  The PR has the `needs-owner` label.
  wait-human  Approved at the head, or `gatekeeper:escalated` is on the PR.
  blocked     The linked issue has an open blocker.
  error       A GitHub lookup failed for this PR. Skip the PR this tick.

CI is green when no head check failed or is pending and at least one check
passed after the clean marker. Skipped jobs (for example `Build` on PRs) are
normal. Runs where every job was skipped come from other PR events and are
ignored, and so are older runs of the same workflow (`ci_checks.effective_checks`).
A base branch without CI has no passed check, so it can never be approved.
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import time
from pathlib import Path

_LOOP_SHARED = Path(__file__).resolve().parents[2] / "loop-shared" / "scripts"
if str(_LOOP_SHARED) not in sys.path:
    sys.path.insert(0, str(_LOOP_SHARED))

from ci_checks import check_state, effective_checks  # noqa: E402
from comment_markers import (  # noqa: E402
    NEEDS_OWNER_LABEL,
    START_MARKER,
    latest_worker_response,
    parse_markers,
)
from issue_deps import DepsError, pr_blockers  # noqa: E402

ESCALATED_LABEL = "gatekeeper:escalated"
ACT_ACTIONS = ("review", "approve", "escalate")
FAILED = {"FAILURE", "ERROR", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED", "STARTUP_FAILURE"}
NOT_BLOCKING = {"SUCCESS", "SKIPPED", "NEUTRAL"}
# Loop skills: the same paths as the `Loop skill tests` workflow. A PR that
# touches them gets `gatekeeper:needs-human` with its approve.
LOOP_SKILL_PREFIXES = (
    ".agents/skills/loop-shared/",
    ".agents/skills/worker-loop/",
    ".agents/skills/gatekeeper-loop/",
    ".agents/skills/producer-loop/",
    ".github/workflows/loop-skill-tests.yml",
)
OWNER_ASSOCIATIONS = {"OWNER", "MEMBER", "COLLABORATOR"}
PR_FIELDS = (
    "number,title,url,headRefName,headRefOid,baseRefName,isDraft,mergeable,"
    "statusCheckRollup,comments,labels,files,body"
)
GH_RETRY_DELAYS = (2.0, 5.0)
DECLINED_ITEM = re.compile(r"\*\*(G\d+\.\d+)\*\*[^\n]*?\bdeclined\b", re.I)


class GhError(RuntimeError):
    pass


def gh(*args: str, sleep=time.sleep) -> str:
    """Run gh. Retry a failed call (GitHub returns 502/504 at times), then raise GhError."""
    for delay in (*GH_RETRY_DELAYS, None):
        result = subprocess.run(["gh", *args], capture_output=True, text=True, encoding="utf-8")
        if result.returncode == 0:
            return result.stdout
        if delay is None:
            raise GhError(f"gh {' '.join(args[:3])} failed: {result.stderr.strip()}")
        sleep(delay)
    raise AssertionError("unreachable")


def ci_result(rollup: list[dict], since: str | None) -> tuple[str, list[str], list[str]]:
    """Return (state, failing, pending). state is green, failing, pending, or not-run."""
    checks = effective_checks(rollup)
    name = lambda c: c.get("name") or c.get("context") or ""  # noqa: E731
    failing = [name(c) for c in checks if check_state(c) in FAILED]
    pending = [name(c) for c in checks
               if check_state(c) not in FAILED and check_state(c) not in NOT_BLOCKING]
    if failing:
        return "failing", failing, pending
    if pending:
        return "pending", failing, pending
    passed_after = [c for c in checks if check_state(c) == "SUCCESS"
                    and (since is None or (c.get("startedAt") or "") >= since)]
    return ("green" if passed_after else "not-run"), failing, pending


def owner_comments_after(comments: list[dict], me: str, since: str | None) -> list[dict]:
    """Unmarked comments from the owner (or @me) newer than the last gatekeeper marker."""
    found = []
    for c in comments:
        login = (c.get("author") or {}).get("login") or ""
        if login.endswith("[bot]") or START_MARKER.match(c.get("body") or ""):
            continue
        if login != me and c.get("authorAssociation") not in OWNER_ASSOCIATIONS:
            continue
        if since is None or c["createdAt"] > since:
            found.append({"createdAt": c["createdAt"], "url": c.get("url")})
    return found


def declined_twice(comments: list[dict], me: str, since: str | None) -> list[str]:
    """`G` items that two worker responses (after `since`) declined."""
    counts: dict[str, int] = {}
    for c in comments:
        if (c.get("author") or {}).get("login") != me or (since and c["createdAt"] <= since):
            continue
        match = START_MARKER.match(c.get("body") or "")
        if not match or match.group(1) != "worker-loop" or not match.group(2).startswith("response"):
            continue
        for item in set(DECLINED_ITEM.findall(c["body"])):
            counts[item] = counts.get(item, 0) + 1
    return sorted(item for item, n in counts.items() if n >= 2)


def decide(pr: dict, me: str, open_blockers: list[int]) -> tuple[str, str]:
    """Return (action, reason) for one PR. See the module docstring."""
    labels = {label["name"] for label in pr.get("labels") or []}
    comments = pr.get("comments") or []
    head, base = pr["headRefOid"], pr["baseRefName"]
    markers, responses = parse_markers(comments, me)
    verdicts = [m for m in markers if m.get("verdict") != "clean"]
    last = verdicts[-1] if verdicts else None
    response = latest_worker_response(last, responses)
    clean = next((m for m in reversed(markers) if m.get("verdict") == "clean"
                  and (last is None or m["createdAt"] > last["createdAt"])
                  and (response is None or m["createdAt"] > response["createdAt"])), None)
    escalated_at = next((m["createdAt"] for m in reversed(verdicts) if m.get("verdict") == "escalate"), None)

    if ESCALATED_LABEL in labels:
        return "wait-human", f"{ESCALATED_LABEL} is on; the owner removes it to resume"
    if open_blockers:
        return "blocked", f"open blocker #{', #'.join(map(str, open_blockers))}"
    if NEEDS_OWNER_LABEL in labels:
        return "wait-owner", f"{NEEDS_OWNER_LABEL} is on; the owner answers first"
    if pr.get("mergeable") == "CONFLICTING":
        return "wait-worker", "merge conflict"
    if owner_comments_after(comments, me, markers[-1]["createdAt"] if markers else None):
        return "review", "owner comment after the last gatekeeper marker"
    if response is not None:
        declined = declined_twice(comments, me, escalated_at)
        if declined:
            return "escalate", f"worker declined {', '.join(declined)} twice"
    if clean and clean.get("head") == head:
        if clean.get("base", base) != base:
            return "review", f"base changed after the clean marker ({clean.get('base')} -> {base})"
        state, _, _ = ci_result(pr.get("statusCheckRollup") or [], clean["createdAt"])
        if state == "green":
            return "approve", "clean at the head and all head CI passed after it"
        if state == "failing":
            return "wait-worker", "CI failing; the worker fixes it"
        return "wait-ci", f"clean at the head; CI {state}"
    if last is None:
        return "review", "not reviewed yet"
    if last.get("head") != head:
        return "review", "new head since the last verdict"
    if last.get("base", base) != base:
        return "review", f"base changed after the last verdict ({last.get('base')} -> {base})"
    verdict = last.get("verdict")
    if verdict == "approve":
        return "wait-human", "approved at the head; a human merges"
    if verdict == "changes-requested":
        if response is None:
            return "wait-worker", "changes requested; no worker response yet"
        return "review", "worker responded to the last verdict"
    return "review", f"{ESCALATED_LABEL} removed by the owner; review again"


def summarize(number: int, me: str) -> dict:
    """One queue entry. A GitHub failure gives action `error` for this PR only."""
    try:
        pr = json.loads(gh("pr", "view", str(number), "--json", PR_FIELDS))
        blockers = pr_blockers(pr, run_gh=gh)
    except (GhError, DepsError, json.JSONDecodeError) as e:
        return {"number": number, "action": "error", "reason": str(e)}
    open_dep = [b["number"] for b in blockers if b["state"] == "open"]
    action, reason = decide(pr, me, open_dep)
    markers, _ = parse_markers(pr.get("comments") or [], me)
    verdicts = [m for m in markers if m.get("verdict") != "clean"]
    escalated_at = next((m["createdAt"] for m in reversed(verdicts) if m.get("verdict") == "escalate"), None)
    rounds = sum(1 for m in verdicts if escalated_at is None or m["createdAt"] > escalated_at)
    reviewed = next((m for m in reversed(markers) if m.get("verdict") != "escalate"), None)
    clean_at = next((m["createdAt"] for m in reversed(markers) if m.get("verdict") == "clean"), None)
    _, failing, pending = ci_result(pr.get("statusCheckRollup") or [], clean_at)
    paths = [f["path"] for f in pr.get("files") or []]
    return {
        "number": pr["number"],
        "action": action,
        "reason": reason,
        "round": rounds + 1,
        "headSha": pr["headRefOid"],
        "reviewedHead": (reviewed or {}).get("head"),
        "base": pr["baseRefName"],
        "loopSkill": any(p.startswith(LOOP_SKILL_PREFIXES) for p in paths),
        "ciFailing": failing,
        "ciPending": pending,
        "labels": sorted(label["name"] for label in pr.get("labels") or []),
        "title": pr["title"],
        "url": pr["url"],
    }


def queue(me: str | None = None, only: int | None = None) -> list[dict]:
    """Entries for my open non-draft PRs, oldest first."""
    me = me or gh("api", "user", "--jq", ".login").strip()
    if only:
        numbers = [only]
    else:
        listed = json.loads(gh("pr", "list", "--author", "@me", "--state", "open",
                               "--json", "number,isDraft", "--limit", "200"))
        numbers = sorted(p["number"] for p in listed if not p["isDraft"])
    return [summarize(n, me) for n in numbers]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--pr", type=int, help="Only this PR number")
    args = parser.parse_args()
    try:
        entries = queue(only=args.pr)
    except (GhError, json.JSONDecodeError) as e:
        sys.stderr.write(f"review_queue GitHub CLI error: {e}\n")
        return 3
    print(json.dumps(entries, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
