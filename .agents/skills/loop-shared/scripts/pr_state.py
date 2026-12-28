#!/usr/bin/env python3
"""Who acts on each of my open PRs: one decider for worker-loop and gatekeeper-loop. Read-only.

Rules, in this order:
1. Failing CI on the head goes to the worker (`fix-ci`). An open blocker,
   `needs-owner`, and the last verdict do not stop it.
2. A `changes-requested` verdict goes to the worker (`address-gatekeeper`)
   until the PR has the `worker:done` label or a `worker-loop: response`
   marker at the current head posted after the verdict (#3540), at the
   verdict head and across later pushes; only an owner comment after the
   verdict on a newer head sends it to the gatekeeper. CI runs only after a
   `clean` verdict. A later `changes-requested` replaces that `clean`, so CI
   that still runs is ignored. The worker reads owner comments when it
   addresses the verdict.
3. When a PR has an update after the last gatekeeper verdict, the gatekeeper
   reviews it. An update is a new head commit, `worker:done`, a `response`
   marker answering the verdict at the current head (#3540), an owner
   comment, or CI that passed after `clean` (the gatekeeper can approve only
   then).
4. Without an update, the last verdict tells who acts next.

Labels: the worker adds `worker:done` each time it pushes or answers. The
gatekeeper removes it with every verdict. A `response` marker whose `head`
matches the current head also counts as the answer (#3540); the label stays
the canonical signal.

`action` (each action belongs to one loop at most, so no PR goes to both):
  review              gatekeeper  Not reviewed yet, or an update after the last verdict.
  escalate            gatekeeper  The worker declined the same `G` item twice.
  address-gatekeeper  worker      The last verdict is `changes-requested` without `worker:done` and without
                                  a `response` marker at the head, at the head or a newer head the owner
                                  has not commented on.
  resolve-conflict    worker      The PR has a merge conflict.
  fix-ci              worker      A CI check failed on the head.
  wait-worker         -           A new head without `worker:done` is younger than 30 minutes.
  wait-ci             -           CI runs on the head, or the last verdict is `clean`.
  wait-owner          -           `needs-owner` without an owner answer, or an `escalate` verdict.
  wait-human          -           Approved at the head. A human merges.
  blocked             -           The linked issue has an open blocker.
  error               -           A GitHub lookup failed for this PR. Both loops skip it.

Head checks are the main CI workflow (`ci.yml`) plus the auxiliary workflows
the loops watch, `UI snapshot` and `Build check`. A failed head check goes to
the worker (`fix-ci`); an in-progress head check waits (`wait-ci`), before any
verdict. `UI snapshot` is one 3-OS matrix run: its latest non-all-skipped run
counts (`ci_checks.effective_checks`). `Build check` is dispatched once per
OS: the latest check per job name counts (`ci_checks.per_target_checks`), so
one OS cannot shadow another. `ciRan` and the clean rule stay tied to
`LibrAgent CI/CD` only: an auxiliary workflow alone can never let the
gatekeeper approve. `ciRan` and `ciFailing` describe the head.

Usage: pr_state.py [--pr N]   (prints one JSON entry per PR)
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import time
from datetime import datetime, timezone

from ci_checks import aux_checks_for_sha, check_state, effective_checks, per_target_checks
from comment_markers import NEEDS_OWNER_LABEL, WORKER_DONE_LABEL, owner_answer, owner_comments, parse_markers
from issue_deps import DepsError, pr_blockers

GATEKEEPER_ACTIONS = frozenset({"review", "escalate"})
WORKER_ACTIONS = frozenset({"address-gatekeeper", "resolve-conflict", "fix-ci"})
DONE = {"SUCCESS", "SKIPPED", "NEUTRAL", "FAILURE", "ERROR", "TIMED_OUT", "CANCELLED",
        "ACTION_REQUIRED", "STARTUP_FAILURE", "STALE"}
FAILED = DONE - {"SUCCESS", "SKIPPED", "NEUTRAL"}
WAIT_AFTER = {
    "clean": ("wait-ci", "reviewed clean; CI runs from the label"),
    "approve": ("wait-human", "approved at the head; a human merges"),
    "escalate": ("wait-owner", "escalated; the owner answers in a comment"),
}
PR_FIELDS = ("number,title,url,headRefName,headRefOid,baseRefName,isDraft,mergeable,"
             "statusCheckRollup,comments,labels,body,commits")
CI_WORKFLOW = "LibrAgent CI/CD"        # `name:` in .github/workflows/ci.yml
SNAPSHOT_WORKFLOW = "UI snapshot"      # `name:` in .github/workflows/ui-snapshot.yml
BUILD_CHECK_WORKFLOW = "Build check"   # `name:` in .github/workflows/build-check.yml
GH_RETRY_DELAYS = (2.0, 5.0)
# GraphQL often returns mergeable=UNKNOWN right after the base advances (#3489).
MERGEABLE_UNKNOWN_DELAY = 2.0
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


def _name(check: dict) -> str:
    return check.get("name") or check.get("context") or ""


def ci_checks(pr: dict) -> list[dict]:
    """Effective head checks of the main CI workflow."""
    rollup = pr.get("statusCheckRollup") or []
    return effective_checks([c for c in rollup if c.get("workflowName") == CI_WORKFLOW])


def head_checks(pr: dict) -> list[dict]:
    """Effective head checks of the main CI workflow and the auxiliary workflows.

    `UI snapshot` is one matrix run: its latest non-all-skipped run counts.
    `Build check` is dispatched once per OS: its latest check per job name
    counts, so one OS cannot shadow another.
    """
    rollup = pr.get("statusCheckRollup") or []
    # The Actions API list (auxChecks, loaded by summarize) has every run of the auxiliary
    # workflows, including the pull_request runs that the rollup lists. Use it when loaded,
    # so a run listed in both is not counted twice. Fall back to the rollup only when absent.
    if "auxChecks" in pr:
        aux = list(pr.get("auxChecks") or [])
    else:
        aux = [c for c in rollup if c.get("workflowName") in (SNAPSHOT_WORKFLOW, BUILD_CHECK_WORKFLOW)]
    return (ci_checks(pr)
            + effective_checks([c for c in aux if c.get("workflowName") == SNAPSHOT_WORKFLOW])
            + per_target_checks([c for c in aux if c.get("workflowName") == BUILD_CHECK_WORKFLOW]))


def failed(checks: list[dict]) -> list[str]:
    """Names of the failed head checks."""
    return [_name(c) for c in checks if check_state(c) in FAILED]


def declined_twice(bodies: list[str]) -> list[str]:
    """`G` items that two worker responses declined."""
    counts: dict[str, int] = {}
    for body in bodies:
        for item in set(DECLINED_ITEM.findall(body)):
            counts[item] = counts.get(item, 0) + 1
    return sorted(item for item, n in counts.items() if n >= 2)


def has_response_for_head(worker: list[dict], last: dict | None, pr: dict) -> bool:
    """True when a worker `response` marker answers `last` at the current head (#3540).

    The marker must be newer than the verdict and its `head` field (full SHA
    or a short SHA of 7+ characters, as workers routinely write) must be a
    prefix of `pr["headRefOid"]`, so WIP pushes and responses at an older SHA
    do not unlock a newer head (#3473 protection).
    """
    if last is None:
        return False
    head = pr.get("headRefOid") or ""
    if not head:
        return False
    for entry in worker:
        if entry.get("kind") != "response":
            continue
        if entry.get("createdAt", "") <= last.get("createdAt", ""):
            continue
        marker_head = entry.get("head", "")
        if len(marker_head) >= 7 and head.startswith(marker_head):
            return True
    return False


WORKER_GRACE_SECONDS = 30 * 60


def _head_committed_at(pr: dict) -> datetime | None:
    # gh pr view --json commits returns at most the first 100 commits, so commits[-1]
    # is not the head on a longer PR. Use the commit whose oid is headRefOid.
    head = pr.get("headRefOid") or ""
    match = next((c for c in pr.get("commits") or [] if head and c.get("oid") == head), None)
    if match is None:
        return None
    raw = match.get("committedDate") or ""
    try:
        return datetime.fromisoformat(raw.replace("Z", "+00:00"))
    except ValueError:
        return None


def waiting_for_worker(pr: dict, labels: set[str], now: datetime | None = None) -> bool:
    """True while a head without worker:done is younger than WORKER_GRACE_SECONDS.

    The worker adds worker:done through pr_finish.py after its checks. A PR that never gets
    worker:done (opened by a human or a cloud agent) becomes reviewable when the grace ends.
    """
    if WORKER_DONE_LABEL in labels:
        return False
    committed = _head_committed_at(pr)
    if committed is None:
        return False
    now = now or datetime.now(timezone.utc)
    return (now - committed).total_seconds() < WORKER_GRACE_SECONDS


def decide(pr: dict, me: str, open_blockers: list[int], now: datetime | None = None) -> tuple[str, str]:
    """Return (action, reason) for one PR. See the module docstring."""
    comments = pr.get("comments") or []
    labels = {label["name"] for label in pr.get("labels") or []}
    verdicts, worker = parse_markers(comments, me)
    last = verdicts[-1] if verdicts else None
    checks = head_checks(pr)
    ci = ci_checks(pr)

    failing = failed(checks)
    if failing:
        return "fix-ci", f"CI failed on the head ({', '.join(failing)})"
    if open_blockers:
        return "blocked", f"open blocker #{', #'.join(map(str, open_blockers))}"
    if NEEDS_OWNER_LABEL in labels and owner_answer(comments, me) is None:
        return "wait-owner", f"{NEEDS_OWNER_LABEL}; the owner answers first"
    if pr.get("mergeable") == "CONFLICTING":
        return "resolve-conflict", "merge conflict"
    done = WORKER_DONE_LABEL in labels
    answered = done or (last is not None and last["verdict"] == "changes-requested"
                        and has_response_for_head(worker, last, pr))
    if last is not None and last["verdict"] == "changes-requested" and not answered:
        if last.get("head") == pr["headRefOid"]:
            return "address-gatekeeper", "changes requested; the worker answers"
        if not owner_comments(comments, me, last["createdAt"]):
            return "address-gatekeeper", "changes requested; the worker has not answered the new head"
    running = [_name(c) for c in checks if check_state(c) not in DONE]
    if running:
        return "wait-ci", f"CI runs on the head ({', '.join(running)})"
    if last is not None and owner_comments(comments, me, last["createdAt"]):
        return "review", "owner comment after the last verdict"
    fresh_head = last is None or last.get("head") != pr["headRefOid"]
    if fresh_head and not answered and waiting_for_worker(pr, labels, now):
        return "wait-worker", "head has no worker:done yet; the worker may still be finishing"
    if last is None:
        return "review", "not reviewed yet"
    if last.get("head") != pr["headRefOid"]:
        return "review", "new head after the last verdict"
    if answered:
        escalated = max((v["createdAt"] for v in verdicts if v["verdict"] == "escalate"), default="")
        declined = declined_twice([w["body"] for w in worker
                                   if w["kind"] == "response" and w["createdAt"] > escalated])
        if declined:
            return "escalate", f"the worker declined {', '.join(declined)} twice"
        if done:
            return "review", f"{WORKER_DONE_LABEL} after the last verdict"
        return "review", "worker response answers the verdict at the head"
    if last["verdict"] == "clean" and ci:
        return "review", "CI passed after the clean verdict"
    return WAIT_AFTER[last["verdict"]]


def summarize(
    number: int,
    me: str,
    sleep=time.sleep,
    unknown_delay: float = MERGEABLE_UNKNOWN_DELAY,
) -> dict:
    """One entry. A GitHub failure gives action `error` for this PR only.

    When `mergeable` is `UNKNOWN`, re-query once after `unknown_delay` so a tick
    does not miss a fresh conflict right after the base advances (#3489).
    """
    try:
        pr = json.loads(gh("pr", "view", str(number), "--json", PR_FIELDS, sleep=sleep))
        if pr.get("mergeable") == "UNKNOWN":
            sleep(unknown_delay)
            pr = json.loads(gh("pr", "view", str(number), "--json", PR_FIELDS, sleep=sleep))
        blockers = pr_blockers(pr, run_gh=gh)
        pr["auxChecks"] = aux_checks_for_sha(pr.get("headRefOid") or "", gh)
    except (GhError, DepsError, json.JSONDecodeError) as e:
        return {"number": number, "action": "error", "reason": str(e)}
    action, reason = decide(pr, me, [b["number"] for b in blockers if b["state"] == "open"])
    verdicts, _ = parse_markers(pr.get("comments") or [], me)
    escalated = max((v["createdAt"] for v in verdicts if v["verdict"] == "escalate"), default="")
    reviewed = [v for v in verdicts if v["verdict"] != "escalate"]
    checks = head_checks(pr)
    ci = ci_checks(pr)
    return {
        "number": pr["number"],
        "action": action,
        "reason": reason,
        "round": 1 + sum(1 for v in verdicts if v["verdict"] != "clean" and v["createdAt"] > escalated),
        "head": pr["headRefName"],
        "headSha": pr["headRefOid"],
        "reviewedHead": reviewed[-1].get("head") if reviewed else None,
        "base": pr["baseRefName"],
        "ciRan": bool(ci),
        "ciFailing": failed(checks),
        "labels": sorted(label["name"] for label in pr.get("labels") or []),
        "title": pr["title"],
        "url": pr["url"],
    }


def me_login() -> str:
    return gh("api", "user", "--jq", ".login").strip()


def queue(me: str | None = None, only: int | None = None) -> list[dict]:
    """Entries for my open non-draft PRs, oldest first."""
    me = me or me_login()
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
        sys.stderr.write(f"pr_state GitHub CLI error: {e}\n")
        return 3
    print(json.dumps(entries, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
