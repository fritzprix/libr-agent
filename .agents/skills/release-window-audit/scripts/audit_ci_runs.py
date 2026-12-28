#!/usr/bin/env python3
"""Forensics on CI runs and base-branch churn for a release window.

Answers "which CI runs burned runner time without producing a gate signal, and why?"
plus "how fast did the base branch move, and did PRs violate the rebase-only rule?".

Reports:
  1. Per-workflow run census (count, outcome, runner time, durations)
  2. Per-OS job failure shape for a target workflow (default: UI snapshot)
  3. Failed step names across the target workflow
  4. Same-SHA recovery test (is a failure deterministic, or a flake?)
  5. Duplicate (branch, sha) dispatches
  6. Base-branch velocity and base-merge-commit violations

Python 3 stdlib only. Requires an authenticated `gh` CLI and a local git clone.

Examples:
  python3 scripts/audit_ci_runs.py
  python3 scripts/audit_ci_runs.py --workflow "UI Snapshot" --jobs-deep
  python3 scripts/audit_ci_runs.py --base-churn --base dev/0.9.x
  python3 scripts/audit_ci_runs.py --format json
"""

from __future__ import annotations

import argparse
import json
import re
import statistics
import subprocess
import sys
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from typing import Any

MERGE_COMMIT_RE = re.compile(r"^Merge\s+(remote-tracking\s+)?branch", re.IGNORECASE)


def run_cmd(cmd: list[str]) -> str:
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                          encoding="utf-8", errors="replace")
    if proc.returncode != 0:
        raise RuntimeError(f"Command failed ({proc.returncode}): {' '.join(cmd)}\n{proc.stderr.strip()}")
    return proc.stdout


def gh_api(path: str) -> Any:
    return json.loads(run_cmd(["gh", "api", path]) or "null")


def parse_iso(ts: str | None) -> datetime | None:
    if not ts:
        return None
    s = ts.strip()
    if s.endswith("Z"):
        s = s[:-1] + "+00:00"
    return datetime.fromisoformat(s).astimezone(timezone.utc)


def latest_release_tag() -> tuple[str, datetime]:
    out = run_cmd(["git", "tag", "--sort=-creatordate", "--list", "v*"])
    tags = [t.strip() for t in out.splitlines()
            if t.strip() and not t.strip().startswith("nightly-") and re.match(r"^v\d+\.\d+\.\d+", t.strip())]
    if not tags:
        raise RuntimeError("No stable vX.Y.Z tag found. Pass --since-tag or --since-date.")
    return tags[0], parse_iso(run_cmd(["git", "log", "-1", "--format=%aI", tags[0]]).strip())


def detect_base_branch() -> str:
    for cand in ("dev/0.9.x", "dev/1.0.x", "main", "master"):
        try:
            run_cmd(["git", "rev-parse", "--verify", f"origin/{cand}"])
            return cand
        except RuntimeError:
            continue
    raise RuntimeError("Could not detect base branch. Pass --base.")


def repo_slug() -> str:
    return run_cmd(["gh", "repo", "view", "--json", "nameWithOwner", "-q", ".nameWithOwner"]).strip()


def fetch_runs(slug: str, since: datetime) -> list[dict[str, Any]]:
    """Page through workflow runs created on/after `since`."""
    runs: list[dict[str, Any]] = []
    cursor = since.strftime("%Y-%m-%d")
    for page in range(1, 31):
        batch = gh_api(f"repos/{slug}/actions/runs?per_page=100&created=>={cursor}&page={page}").get("workflow_runs", [])
        if not batch:
            break
        keep = [r for r in batch if (parse_iso(r.get("created_at")) or datetime.max.replace(tzinfo=timezone.utc)) >= since]
        runs.extend(keep)
        if len(batch) < 100:
            break
    return runs


def run_duration_hours(r: dict[str, Any]) -> float:
    s, e = parse_iso(r.get("run_started_at")), parse_iso(r.get("updated_at"))
    if not (s and e):
        return 0.0
    return max(0.0, (e - s).total_seconds() / 3600.0)


def os_of(job_name: str) -> str:
    low = job_name.lower()
    for os_name in ("windows", "ubuntu", "macos", "mac"):
        if os_name in low:
            return "macos" if os_name.startswith("mac") else os_name
    return "unknown"


def fetch_jobs(slug: str, run_id: int) -> list[dict[str, Any]]:
    try:
        return gh_api(f"repos/{slug}/actions/runs/{run_id}/jobs").get("jobs", [])
    except RuntimeError:
        return []


def analyze(workflow_filter: str | None, slug: str, runs: list[dict[str, Any]],
            jobs_deep: bool) -> dict[str, Any]:
    by_wf: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for r in runs:
        by_wf[r.get("name") or r.get("display_title") or "unknown"].append(r)

    census = {}
    for name, rs in sorted(by_wf.items(), key=lambda kv: -len(kv[1])):
        outcomes = Counter(r.get("conclusion") or "in_progress" for r in rs)
        events = Counter(r.get("event") or "?" for r in rs)
        succ = [run_duration_hours(r) for r in rs if r.get("conclusion") == "success"]
        census[name] = {
            "runs": len(rs),
            "events": dict(events.most_common()),
            "outcomes": dict(outcomes.most_common()),
            "success_runner_hours": round(sum(succ), 1),
            "median_minutes": round(statistics.median(succ) * 60, 1) if succ else None,
        }

    target = None
    if workflow_filter:
        target = next((n for n in by_wf if workflow_filter.lower() in n.lower()), None)
    deep: dict[str, Any] = {}
    if target and jobs_deep:
        rs = by_wf[target]
        with ThreadPoolExecutor(max_workers=6) as pool:
            job_lists = list(pool.map(lambda r: fetch_jobs(slug, r["id"]), rs))

        os_fail: Counter = Counter()
        os_total: Counter = Counter()
        failed_steps: Counter = Counter()
        shape: Counter = Counter()
        for r, jobs in zip(rs, job_lists):
            if not jobs:
                continue
            failed_os = {os_of(j.get("name", "")) for j in jobs if j.get("conclusion") == "failure"}
            for j in jobs:
                o = os_of(j.get("name", ""))
                os_total[o] += 1
                if j.get("conclusion") == "failure":
                    os_fail[o] += 1
                    for st in (j.get("steps") or []):
                        if st.get("conclusion") == "failure":
                            failed_steps[st.get("name", "?")] += 1
            if failed_os:
                shape["+".join(sorted(failed_os))] += 1

        sha_outcomes: dict[str, set] = defaultdict(set)
        dispatches: Counter = Counter()
        for r in rs:
            sha_outcomes[r.get("head_sha", "?")].add(r.get("conclusion") or "?")
            dispatches[(r.get("head_branch"), r.get("head_sha"))] += 1

        both = [s for s, o in sha_outcomes.items()
                if "failure" in o and "success" in o]
        deep = {
            "workflow": target,
            "per_os_job_failure": {o: {"failed": os_fail[o], "total": os_total[o],
                                       "rate_pct": round(100.0 * os_fail[o] / os_total[o], 1) if os_total[o] else 0.0}
                                   for o in sorted(os_total)},
            "failure_shape": dict(shape.most_common()),
            "failed_steps": dict(failed_steps.most_common(10)),
            "same_sha_recovery": {
                "distinct_shas": len(sha_outcomes),
                "shas_with_both_failure_and_success": len(both),
                "interpretation": ("low count => failures are deterministic per head; re-running the same "
                                   "SHA rarely recovers, a real fix plus a new head is required"),
            },
            "duplicate_dispatches": {f"{b}@{s[:8]}": n for (b, s), n in dispatches.items() if n > 1},
        }

    return {"census": census, "deep": deep}


def base_churn(base: str, since: datetime) -> dict[str, Any]:
    """Measure base velocity and find base-merge commits that rode into the base.

    A `Merge remote-tracking branch 'origin/<base>'` commit inside a PR branch creates a
    new head and invalidates any CI run already keyed to the previous head. After the PR
    merges, those commits are visible in the base history, so they can be found with git
    alone -- no per-PR API calls.
    """
    since_s = since.strftime("%Y-%m-%d")
    count = int(run_cmd(["git", "rev-list", "--count", "--since", since_s, f"origin/{base}"]).strip() or 0)
    days = max(1.0, (datetime.now(timezone.utc) - since).total_seconds() / 86400.0)

    log = run_cmd(["git", "log", "--since", since_s, "--format=%H%x1f%s", f"origin/{base}"])
    violations = []
    for line in log.splitlines():
        if "\x1f" not in line:
            continue
        sha, subject = line.split("\x1f", 1)
        if MERGE_COMMIT_RE.match(subject) and not subject.lower().startswith("merge pull request"):
            # Attribute to the merge that carried it into the base.
            pr = None
            try:
                carriers = run_cmd(["git", "rev-list", "--ancestry-path", "--merges",
                                    "--format=%H", f"{sha}..origin/{base}"]).split()
                if carriers:
                    carrier_msg = run_cmd(["git", "log", "-1", "--format=%s", carriers[-1].strip()])
                    m = re.search(r"#(\d+)", carrier_msg)
                    pr = int(m.group(1)) if m else None
            except RuntimeError:
                pass
            violations.append({"pr": pr, "sha": sha[:8], "message": subject[:90]})

    return {
        "base_branch": base,
        "commits_on_base": count,
        "commits_per_day": round(count / days, 1),
        "base_merge_commit_violations": violations,
        "note": ("A base-merge commit inside a PR branch creates a new head, invalidating any CI run "
                 "already keyed to the previous head. Verify the rebase-only rule in the worker skill."),
    }


def render_md(r: dict[str, Any]) -> str:
    out = [f"# CI & Base Churn Audit: `{r['window']['since_label']}` -> HEAD", ""]
    out += ["## Workflow census", "",
            "| Workflow | Runs | Events | Outcomes | Success runner h | Median |",
            "| --- | --- | --- | --- | --- | --- |"]
    for name, v in r["census"]["census"].items():
        out.append(f"| {name} | {v['runs']} | {json.dumps(v['events'])} | {json.dumps(v['outcomes'])} | "
                   f"{v['success_runner_hours']} | {v['median_minutes']}m |")

    d = r["census"].get("deep") or {}
    if d:
        out += ["", f"## Deep dive: {d['workflow']}", "", "### Per-OS job failure rate", "",
                "| OS | Failed | Total | Rate |", "| --- | --- | --- | --- |"]
        for o, v in d["per_os_job_failure"].items():
            out.append(f"| {o} | {v['failed']} | {v['total']} | {v['rate_pct']}% |")
        out += ["", "### Failure shape (which OS combination failed)", ""]
        for k, v in d["failure_shape"].items():
            out.append(f"- `{k}`: {v}")
        out += ["", "### Failed steps", ""]
        for k, v in d["failed_steps"].items():
            out.append(f"- {k}: {v}")
        sr = d["same_sha_recovery"]
        out += ["", "### Same-SHA recovery test", "",
                f"- Distinct SHAs: {sr['distinct_shas']}",
                f"- SHAs with both a failure and a later success: {sr['shas_with_both_failure_and_success']}",
                f"- {sr['interpretation']}", ""]
        dup = d["duplicate_dispatches"]
        out += [f"### Duplicate (branch, sha) dispatches: {len(dup)}", ""]
        for k, v in list(dup.items())[:20]:
            out.append(f"- `{k}` dispatched {v}x")

    bc = r.get("base_churn")
    if bc:
        out += ["", "## Base-branch churn", "",
                f"- `{bc['base_branch']}`: {bc['commits_on_base']} commits "
                f"({bc['commits_per_day']}/day) in the window",
                f"- Base-merge-commit violations: {len(bc['base_merge_commit_violations'])}", ""]
        for v in bc["base_merge_commit_violations"]:
            out.append(f"- PR #{v['pr']} `{v['sha']}`: {v['message']}")
        out += ["", bc["note"]]
    return "\n".join(out)


def main() -> int:
    ap = argparse.ArgumentParser(description="CI run forensics and base-churn measurement.")
    ap.add_argument("--since-tag")
    ap.add_argument("--since-date")
    ap.add_argument("--base")
    ap.add_argument("--workflow", default="UI Snapshot", help="Workflow name substring to deep-dive.")
    ap.add_argument("--jobs-deep", action="store_true", help="Fetch jobs per run (slower, more API calls).")
    ap.add_argument("--base-churn", action="store_true", help="Also measure base-branch velocity.")
    ap.add_argument("--max-runs", type=int, default=3000)
    ap.add_argument("--format", choices=("md", "json"), default="md")
    args = ap.parse_args()

    if args.since_tag or args.since_date:
        tag = args.since_tag or "custom"
        since = (parse_iso(args.since_date) if args.since_date
                 else parse_iso(run_cmd(["git", "log", "-1", "--format=%aI", args.since_tag]).strip()))
    else:
        tag, since = latest_release_tag()
    base = args.base or detect_base_branch()
    slug = repo_slug()

    runs = fetch_runs(slug, since)[: args.max_runs]
    result = {"window": {"since_label": tag, "since": since.isoformat(), "base_branch": base},
              "runs_fetched": len(runs),
              "census": analyze(args.workflow, slug, runs, args.jobs_deep)}
    if args.base_churn:
        result["base_churn"] = base_churn(base, since)

    print(json.dumps(result, indent=2) if args.format == "json" else render_md(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())