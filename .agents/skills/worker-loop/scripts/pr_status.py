#!/usr/bin/env python3
"""Summarize actionable state for the current user's open PRs.

Prints JSON: one entry per open PR authored by @me with merge state, failing
and pending checks, unresolved review threads, and PR comments from others
that arrived after the latest commit, plus the latest gatekeeper-loop verdict
(own marker comments only). `nextAction` is one of `WORK_ACTIONS` (the worker
does it now) or a wait state (the worker skips the PR). Failing CI is always
`fix-ci`: no review turn, no `needs-owner` label, and no attempt count hides it.
`mergeable == UNKNOWN` is refetched with a short backoff.
Bodies are truncated; fetch the full text only for items you act on.
"""
from __future__ import annotations

import argparse
import json
import subprocess
import sys
import time
from collections.abc import Callable, Iterable
from pathlib import Path

import worker_claims
import worker_state

_LOOP_SHARED = Path(__file__).resolve().parents[2] / "loop-shared" / "scripts"
if str(_LOOP_SHARED) not in sys.path:
    sys.path.insert(0, str(_LOOP_SHARED))

from ci_checks import check_state, effective_checks  # noqa: E402
from comment_markers import (  # noqa: E402
    NEEDS_OWNER_LABEL,
    START_MARKER,
    latest_worker_response,
    owner_answer,
    parse_markers,
    reply_targets,
)
from issue_deps import DepsError, pr_blockers  # noqa: E402
from issue_candidates import GhError  # noqa: E402

THREADS_QUERY = """
query($owner: String!, $name: String!, $number: Int!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      reviewThreads(first: 100, after: $cursor) {
        pageInfo {
          hasNextPage
          endCursor
        }
        nodes {
          id isResolved isOutdated path line
          comments(first: 1) { nodes { author { login } body url } }
        }
      }
    }
  }
}
"""

FAILED = {"FAILURE", "ERROR", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED", "STARTUP_FAILURE"}
PENDING = {"PENDING", "QUEUED", "IN_PROGRESS", "WAITING", "EXPECTED", "REQUESTED"}
PR_FIELDS = (
    "number,title,body,url,headRefName,headRefOid,baseRefName,isDraft,mergeable,"
    "mergeStateStatus,reviewDecision,statusCheckRollup,commits,comments,labels"
)
UNKNOWN_RETRY_DELAYS = (2.0, 4.0, 8.0)
# Actions that are worker work. Every other nextAction is a wait state.
WORK_ACTIONS = frozenset({
    "resolve-conflict", "rebase", "follow-owner-answer", "address-gatekeeper", "fix-ci", "triage-comments",
})


def gh(*args: str) -> str:
    result = subprocess.run(["gh", *args], capture_output=True, text=True, encoding="utf-8")
    if result.returncode != 0:
        raise GhError(f"gh {' '.join(args)} failed: {result.stderr.strip()}")
    return result.stdout


def short(text: str | None, limit: int = 240) -> str:
    text = " ".join((text or "").split())
    return text if len(text) <= limit else text[: limit - 1] + "…"


def gatekeeper_state(comments: list[dict], me: str, head_sha: str) -> dict | None:
    """Latest gatekeeper verdict (own comments only) and whether it awaits the worker.

    Built on `comment_markers.parse_markers` and `latest_worker_response` so the
    fixed-kind filtering lives in one place: only a `response` marker settles a
    round (issue #2994, gatekeeper G1.1). Unknown kinds, `reply`, and
    `ci-attempt` markers never settle a round.
    """
    verdicts, responses = parse_markers(comments, me)
    if not verdicts:
        return None
    verdict = verdicts[-1]
    verdict["awaitingWorker"] = (
        verdict.get("verdict") == "changes-requested"
        and verdict.get("head") == head_sha
        and latest_worker_response(verdict, responses) is None
    )
    return verdict


def rebase_ready(blockers: list[dict], comments: list[dict], me: str, head_sha: str) -> bool:
    """True when a blocker closed after the latest `clean` marker at the head.

    The PR must have blocker links, none of them open, a `clean` marker as the
    latest gatekeeper marker at `head_sha`, and a blocker closed after it.
    """
    if not blockers or any(b["state"] == "open" for b in blockers):
        return False
    verdicts, _ = parse_markers(comments, me)
    if not verdicts or verdicts[-1].get("verdict") != "clean" or verdicts[-1].get("head") != head_sha:
        return False
    clean_at = verdicts[-1].get("createdAt") or ""
    return any((b.get("closed_at") or "") > clean_at for b in blockers)


def fetch_until_mergeable_known(
    fetch: Callable[[], dict],
    sleep: Callable[[float], None] = time.sleep,
    delays: Iterable[float] = UNKNOWN_RETRY_DELAYS,
) -> dict:
    """Refetch while GitHub is still computing `mergeable`; return the last PR JSON."""
    pr = fetch()
    for delay in delays:
        if pr.get("mergeable") != "UNKNOWN":
            break
        sleep(delay)
        pr = fetch()
    return pr


def select_next_action(
    *,
    conflicting: bool,
    gatekeeper: dict | None,
    has_comments: bool,
    failing: list[str],
    pending: list[str],
    waiting_owner: bool = False,
    owner_answered: bool = False,
    blockers: list[int] | None = None,
    rebase_ready: bool = False,
    behind: bool = False,
    blocker_lookup_error: str | None = None,
    head_sha: str | None = None,
) -> str:
    if blocker_lookup_error:
        # Fail closed (#2995 G3.1): never push on a guess; the lookup is retried.
        return "report-lookup-error"
    if blockers:
        return "wait-blocker"
    if waiting_owner:
        # An open owner question parks the PR, but never hides failing CI (#3123).
        return "fix-ci" if failing else "wait-owner"
    if conflicting:
        return "resolve-conflict"
    if rebase_ready or behind:
        return "rebase"
    if owner_answered:
        return "follow-owner-answer"
    if gatekeeper and gatekeeper["awaitingWorker"]:
        return "address-gatekeeper"
    if failing:
        return "fix-ci"
    if has_comments:
        return "triage-comments"
    if pending:
        return "wait-ci"
    at_head = bool(gatekeeper and head_sha and gatekeeper.get("head") == head_sha)
    if at_head and gatekeeper.get("verdict") in ("approve", "escalate"):
        return "wait-human"
    return "wait-gatekeeper"


def new_triage_comments(
    comments: list[dict], last_commit_at: str, replied: set[str]
) -> list[dict]:
    """Comments that need triage: non-bot, unmarked, posted after the latest commit.

    Includes human owner comments even when the owner shares login @me.
    A comment whose id is in `replied` (answered by a worker-loop `reply`
    marker, see comment_markers.reply_targets) is settled and excluded.
    """
    new_comments = []
    for c in comments:
        author_login = (c.get("author") or {}).get("login") or ""
        body = c.get("body") or ""
        if author_login.endswith("[bot]") or START_MARKER.match(body):
            continue
        if str(c.get("id")) in replied:
            continue
        if c.get("createdAt", "") > last_commit_at:
            new_comments.append({
                "id": c.get("id"),
                "author": author_login,
                "createdAt": c["createdAt"],
                "body": short(body),
                "url": c.get("url"),
            })
    return new_comments


def summarize(number: int, owner: str, name: str, me: str, claimed_by: str | None = None) -> dict:
    pr = fetch_until_mergeable_known(lambda: json.loads(gh("pr", "view", str(number), "--json", PR_FIELDS)))
    mergeable_unknown = pr.get("mergeable") == "UNKNOWN"
    comments = pr.get("comments") or []
    head_sha = pr["headRefOid"]
    labels = sorted(label["name"] for label in pr.get("labels") or [])
    gatekeeper = gatekeeper_state(comments, me, head_sha)
    blocker_error: str | None = None
    try:
        blockers = pr_blockers(pr, run_gh=gh)
    except DepsError as e:
        blockers = []
        blocker_error = str(e)
    open_dep = [b["number"] for b in blockers if b["state"] == "open"]
    ready_to_rebase = rebase_ready(blockers, comments, me, head_sha)
    checks = effective_checks(pr.get("statusCheckRollup") or [])
    failing = [c.get("name") or c.get("context") for c in checks if check_state(c) in FAILED]
    pending = [c.get("name") or c.get("context") for c in checks if check_state(c) in PENDING]

    threads = []
    cursor = None
    while True:
        args = ["api", "graphql", "-f", f"query={THREADS_QUERY}", "-F", f"owner={owner}",
                "-F", f"name={name}", "-F", f"number={number}"]
        if cursor:
            args.extend(["-F", f"cursor={cursor}"])
        threads_raw = json.loads(gh(*args))
        review_threads = (
            threads_raw.get("data", {}).get("repository", {}).get("pullRequest", {}).get("reviewThreads") or {}
        )
        nodes = review_threads.get("nodes") or []
        for node in nodes:
            if node["isResolved"]:
                continue
            first = (node["comments"]["nodes"] or [{}])[0]
            threads.append({
                "threadId": node["id"],
                "outdated": node["isOutdated"],
                "path": node["path"],
                "line": node["line"],
                "author": (first.get("author") or {}).get("login"),
                "body": short(first.get("body")),
                "url": first.get("url"),
            })
        page_info = review_threads.get("pageInfo") or {}
        if not page_info.get("hasNextPage"):
            break
        cursor = page_info.get("endCursor")

    commits = pr.get("commits") or []
    last_commit_at = commits[-1]["committedDate"] if commits else ""
    # A comment answered by a worker-loop `reply` marker (reply-to=<comment id>)
    # is settled and not a triage item.
    new_comments = new_triage_comments(comments, last_commit_at, reply_targets(comments, me))

    answer = owner_answer(comments, me) if NEEDS_OWNER_LABEL in labels else None
    next_action = select_next_action(
        conflicting=pr.get("mergeable") == "CONFLICTING",
        gatekeeper=gatekeeper,
        has_comments=bool(threads or new_comments),
        failing=failing,
        pending=pending,
        waiting_owner=NEEDS_OWNER_LABEL in labels and answer is None,
        owner_answered=answer is not None,
        blockers=open_dep,
        rebase_ready=ready_to_rebase,
        behind=pr.get("mergeStateStatus") == "BEHIND",
        blocker_lookup_error=blocker_error,
        head_sha=head_sha,
    )
    if claimed_by:
        next_action = "claimed"

    return {
        "number": pr["number"],
        "title": pr["title"],
        "url": pr["url"],
        "head": pr["headRefName"],
        "base": pr["baseRefName"],
        "draft": pr["isDraft"],
        "mergeable": pr.get("mergeable"),
        "mergeState": pr.get("mergeStateStatus"),
        "mergeableUnknown": mergeable_unknown,
        "reviewDecision": pr.get("reviewDecision"),
        "failingChecks": failing,
        "pendingChecks": pending,
        "unresolvedThreads": threads,
        "newComments": new_comments,
        "gatekeeper": gatekeeper,
        "openBlockers": open_dep,
        "blockerLookupError": blocker_error,
        "currentHeadSha": head_sha,
        "ownerAnswer": answer,
        "claimedBy": claimed_by,
        "nextAction": next_action,
    }


def pr_summaries(worker: str, only: int | None = None) -> list[dict]:
    """Summaries of my open non-draft PRs, oldest first."""
    claims = worker_claims.load_claims()
    repo = json.loads(gh("repo", "view", "--json", "owner,name"))
    owner, name = repo["owner"]["login"], repo["name"]
    me = gh("api", "user", "--jq", ".login").strip()
    if only:
        numbers = [only]
    else:
        listed = json.loads(gh("pr", "list", "--author", "@me", "--state", "open", "--json", "number,isDraft"))
        numbers = sorted(p["number"] for p in listed if not p.get("isDraft"))
    return [
        summarize(n, owner, name, me, worker_claims.claimed_by_other(claims, f"pr:{n}", worker))
        for n in numbers
    ]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pr", type=int, help="Only this PR number")
    parser.add_argument("--worker", default=None, help="Worker name (default: $WORKER_ID or 'worker')")
    args = parser.parse_args()
    try:
        summaries = pr_summaries(worker_state.worker_name(args.worker), args.pr)
    except GhError as e:
        sys.exit(str(e))
    print(json.dumps(summaries, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
