#!/usr/bin/env python3
"""Attribute wall-clock time in a release window to the holder that caused each wait.

Answers "where did the hours actually go?" for a release window (last stable tag ->
HEAD of the base branch). Reads GitHub PR comment markers produced by worker-loop and
gatekeeper-loop, splits every PR timeline into attributed segments, and reports:

  1. PR census for the window
  2. Time attribution by holder bucket (the headline table)
  3. Phase-gap distributions (open -> first review, clean -> approve, approve -> merge)
  4. Review-latency vs queue-depth correlation
  5. Friction-tag validation (are the tags real or measurement artifacts?)

Python 3 stdlib only. Requires an authenticated `gh` CLI.

Examples:
  python3 scripts/audit_release_window.py
  python3 scripts/audit_release_window.py --since-tag v0.9.37 --base dev/0.9.x
  python3 scripts/audit_release_window.py --format json
  python3 scripts/audit_release_window.py --pr 3529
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

GATEKEEPER_RE = re.compile(r"<!--\s*gatekeeper-loop:([^>]+?)-->", re.IGNORECASE)
WORKER_RE = re.compile(r"<!--\s*worker-loop:([^>]+?)-->", re.IGNORECASE)
KV_RE = re.compile(r"(\w+)=([^\s]+)")

# Holder buckets. Each answers "who is the wait attributable to?".
BUCKETS = ("gatekeeper", "ci-gatekeeper", "worker-fix", "human-merge")
BUCKET_LABELS = {
    "gatekeeper": "Waiting for the gatekeeper (TTFR + re-review)",
    "ci-gatekeeper": "CI + gatekeeper after a `clean` verdict",
    "worker-fix": "Worker fixing review feedback",
    "human-merge": "Waiting for the human to merge",
}


def run_cmd(cmd: list[str]) -> str:
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                          encoding="utf-8", errors="replace")
    if proc.returncode != 0:
        raise RuntimeError(f"Command failed ({proc.returncode}): {' '.join(cmd)}\n{proc.stderr.strip()}")
    return proc.stdout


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
    tag = tags[0]
    return tag, parse_iso(run_cmd(["git", "log", "-1", "--format=%aI", tag]).strip())


def detect_base_branch() -> str:
    for cand in ("dev/0.9.x", "dev/1.0.x", "main", "master"):
        try:
            run_cmd(["git", "rev-parse", "--verify", f"origin/{cand}"])
            return cand
        except RuntimeError:
            continue
    raise RuntimeError("Could not detect base branch. Pass --base.")


def fmt_delta(seconds: float | None) -> str:
    if seconds is None:
        return "-"
    m = seconds / 60.0
    if m < 60:
        return f"{m:.0f}m"
    if m < 2880:
        return f"{m / 60:.1f}h"
    return f"{m / 1440:.1f}d"


def dist(values: list[float]) -> dict[str, Any]:
    if not values:
        return {"n": 0}
    s = sorted(values)
    p90 = s[min(len(s) - 1, int(round(0.9 * (len(s) - 1))))]
    return {
        "n": len(s),
        "total_h": round(sum(s) / 3600.0, 1),
        "median_m": round(statistics.median(s) / 60.0, 1),
        "p90_m": round(p90 / 60.0, 1),
        "max_m": round(s[-1] / 60.0, 1),
    }


def parse_events(pr: dict[str, Any]) -> list[dict[str, Any]]:
    """Flatten comments + reviews into a sorted timeline of attributable events."""
    events: list[dict[str, Any]] = []
    for c in (pr.get("comments") or []):
        body = c.get("body") or ""
        at = parse_iso(c.get("createdAt"))
        if at is None:
            continue
        head = body[:300]
        gk = GATEKEEPER_RE.search(head)
        wk = WORKER_RE.search(head)
        if gk:
            attrs = dict(KV_RE.findall(gk.group(1)))
            events.append({"at": at, "type": "gk", "verdict": attrs.get("verdict", "unknown")})
        elif wk:
            raw = wk.group(1).strip()
            sub = raw.split()[0] if raw.split() else "unknown"
            events.append({"at": at, "type": f"wk:{sub}"})
        else:
            events.append({"at": at, "type": "other"})
    events.sort(key=lambda e: e["at"])
    return events


def attribute(pr: dict[str, Any]) -> dict[str, Any]:
    """Split one PR timeline into holder-attributed segments."""
    created = parse_iso(pr.get("createdAt"))
    merged = parse_iso(pr.get("mergedAt"))
    events = parse_events(pr)
    if created is None:
        return {"number": pr.get("number"), "segments": [], "gaps": {}}

    segs: list[dict[str, Any]] = []

    def add(bucket: str, start: datetime, end: datetime) -> None:
        secs = (end - start).total_seconds()
        if secs > 0:
            segs.append({"bucket": bucket, "seconds": secs,
                         "from": start.isoformat(), "to": end.isoformat()})

    gk = [e for e in events if e["type"] == "gk"]
    cleans = [e for e in gk if e["verdict"] == "clean"]
    approvals = [e for e in gk if e["verdict"] == "approve"]
    changes = [e for e in gk if e["verdict"] == "changes-requested"]

    # 1. gatekeeper: PR open -> first verdict (TTFR), then every non-verdict event -> the
    #    next verdict that follows it *and* follows an earlier verdict (a re-review, not a
    #    second copy of the TTFR segment already added above).
    if gk:
        add("gatekeeper", created, gk[0]["at"])
        seen_verdict = False
        for e in events:
            if e["type"] == "gk":
                seen_verdict = True
                continue
            if not seen_verdict:
                continue
            nxt = next((g for g in gk if g["at"] > e["at"]), None)
            if nxt is not None:
                add("gatekeeper", e["at"], nxt["at"])

    # 2. ci-gatekeeper: each `clean` -> the approval it was waiting for (or the next verdict)
    for c in cleans:
        target = next((a for a in approvals if a["at"] > c["at"]), None)
        if target is None:
            target = next((g for g in gk if g["at"] > c["at"]), None)
        if target is not None:
            add("ci-gatekeeper", c["at"], target["at"])

    # 3. worker-fix: each changes-requested -> the next non-gatekeeper event
    for r in changes:
        nxt = next((e for e in events if e["at"] > r["at"] and e["type"] != "gk"), None)
        if nxt is not None:
            add("worker-fix", r["at"], nxt["at"])

    # 4. human-merge: last approval -> merge
    if approvals and merged:
        add("human-merge", approvals[-1]["at"], merged)

    gaps: dict[str, Any] = {}
    per_gap: dict[str, list[float]] = defaultdict(list)
    if gk:
        per_gap["open_to_first_review_s"].append((gk[0]["at"] - created).total_seconds())
    for a in approvals:
        preceding = [c for c in cleans if c["at"] < a["at"]]
        if preceding:
            per_gap["clean_to_approve_s"].append((a["at"] - preceding[-1]["at"]).total_seconds())
    if approvals and merged:
        per_gap["approve_to_merge_s"].append((merged - approvals[-1]["at"]).total_seconds())

    return {"number": pr.get("number"), "title": pr.get("title", ""),
            "created_at": pr.get("createdAt"), "merged_at": pr.get("mergedAt"),
            "segments": segs, "gaps": gaps, "per_gap": {k: v for k, v in per_gap.items()},
            "clean_count": len(cleans), "approve_count": len(approvals),
            "changes_requested": len(changes)}


def fetch_pr(number: int) -> dict[str, Any]:
    fields = "number,title,state,url,createdAt,mergedAt,closedAt,labels,comments,reviews"
    return json.loads(run_cmd(["gh", "pr", "view", str(number), "--json", fields]))


def validate_friction(attributions: list[dict[str, Any]], prs: list[dict[str, Any]]) -> dict[str, Any]:
    """Check whether gatekeeper verdict streaks are real churn or the designed handshake."""
    transitions: Counter = Counter()
    adjacent_cr: list[int] = []
    for pr in prs:
        events = parse_events(pr)
        gk = [e for e in events if e["type"] == "gk"]
        for a, b in zip(gk, gk[1:]):
            transitions[f"{a['verdict']}->{b['verdict']}"] += 1
            # true streak = two consecutive gatekeeper verdicts with no worker comment between
            between = [e for e in events if a["at"] < e["at"] < b["at"] and e["type"].startswith("wk")]
            if a["verdict"] == "changes-requested" and b["verdict"] == "changes-requested" and not between:
                adjacent_cr.append(pr["number"])
    return {
        "verdict_transitions": dict(transitions.most_common()),
        "adjacent_cr_cr_prs": sorted(set(adjacent_cr)),
        "note": ("clean->approve pairs are the designed two-step (clean starts CI, approve follows it). "
                 "Only adjacent changes-requested pairs with no intervening worker comment are real churn."),
    }


def concurrency_ttfr(attributions: list[dict[str, Any]], prs: list[dict[str, Any]]) -> dict[str, Any]:
    """Correlate time-to-first-review with how many PRs were already open."""
    windows = []
    for pr in prs:
        c, m = parse_iso(pr.get("createdAt")), parse_iso(pr.get("mergedAt") or pr.get("closedAt"))
        if c:
            windows.append((pr["number"], c, m))
    buckets: dict[str, list[float]] = defaultdict(list)
    edges = [(0, 4, "0-4"), (5, 9, "5-9"), (10, 14, "10-14"), (15, 10**9, "15+")]
    by_num = {a["number"]: a for a in attributions}
    for num, created, _ in windows:
        open_at_open = sum(1 for _, c, m in windows if c <= created and (m is None or m >= created))
        label = next(lbl for lo, hi, lbl in edges if lo <= open_at_open <= hi)
        gap = next(iter(by_num.get(num, {}).get("per_gap", {}).get("open_to_first_review_s") or [None]), None)
        if gap is not None:
            buckets[label].append(gap)
    return {lbl: dist(buckets[lbl]) for _, _, lbl in edges}


def build_report(since_label: str, since: datetime, base: str, prs: list[dict[str, Any]]) -> dict[str, Any]:
    with ThreadPoolExecutor(max_workers=8) as pool:
        full = list(pool.map(fetch_pr, [p["number"] for p in prs]))
    attributions = [attribute(p) for p in full]

    totals: dict[str, list[float]] = defaultdict(list)
    for a in attributions:
        for s in a["segments"]:
            totals[s["bucket"]].append(s["seconds"])

    tracked = sum(sum(v) for v in totals.values())
    attribution = {
        b: {**dist(totals[b]), "share_pct": round(100.0 * sum(totals[b]) / tracked, 1) if tracked else 0.0,
            "label": BUCKET_LABELS[b]}
        for b in BUCKETS if totals[b]
    }

    gaps: dict[str, list[float]] = defaultdict(list)
    worst: dict[str, list[tuple[int, float]]] = defaultdict(list)
    for a in attributions:
        for k, vals in a.get("per_gap", {}).items():
            for v in vals:
                gaps[k].append(v)
                worst[k].append((a["number"], v))

    return {
        "window": {"since_label": since_label, "since": since.isoformat(), "base_branch": base},
        "census": {
            "total_prs": len(prs),
            "merged": sum(1 for p in prs if p.get("state") == "MERGED"),
            "open": sum(1 for p in prs if p.get("state") == "OPEN"),
            "closed_unmerged": sum(1 for p in prs if p.get("state") == "CLOSED"),
        },
        "time_attribution": attribution,
        "tracked_hours": round(tracked / 3600.0, 1),
        "phase_gaps": {k: {**dist(v), "worst": sorted(worst[k], key=lambda t: -t[1])[:5]}
                       for k, v in gaps.items()},
        "ttfr_vs_queue_depth": concurrency_ttfr(attributions, prs),
        "friction_validation": validate_friction(attributions, full),
        "_attributions": attributions,
    }


def render_md(r: dict[str, Any]) -> str:
    w, c = r["window"], r["census"]
    out = [f"# Release Window Audit: `{w['since_label']}` -> HEAD (`{w['base_branch']}`)", ""]
    out += [f"Window start {w['since']}. {c['total_prs']} PRs — {c['merged']} merged, "
            f"{c['open']} open, {c['closed_unmerged']} closed-unmerged.", ""]

    out += ["## Time attribution", "",
            f"Tracked inter-event latency: **{r['tracked_hours']}h** across the window.", "",
            "| Phase | Share | Total | Median segment | n |", "| --- | --- | --- | --- | --- |"]
    for b, v in sorted(r["time_attribution"].items(), key=lambda kv: -kv[1]["total_h"]):
        out.append(f"| {v['label']} | {v['share_pct']}% | {v['total_h']}h | {v['median_m']}m | {v['n']} |")

    out += ["", "## Phase gaps", "",
            "| Phase gap | n | Median | p90 | Max |", "| --- | --- | --- | --- | --- |"]
    for k, v in r["phase_gaps"].items():
        out.append(f"| `{k}` | {v['n']} | {v['median_m']}m | {v['p90_m']}m | {v['max_m']}m |")
    out.append("")
    for k, v in r["phase_gaps"].items():
        worst = ", ".join(f"#{n} {fmt_delta(s)}" for n, s in v["worst"])
        out.append(f"- Worst `{k}`: {worst}")

    out += ["", "## Time-to-first-review vs queue depth", "",
            "| Open PRs at open | n | Median TTFR |", "| --- | --- | --- |"]
    for k, v in r["ttfr_vs_queue_depth"].items():
        if v.get("n"):
            out.append(f"| {k} | {v['n']} | {fmt_delta(v['median_m'] * 60)} |")

    fv = r["friction_validation"]
    out += ["", "## Friction-tag validation", "",
            "Gatekeeper verdict transitions: "
            + ", ".join(f"{k} {v}" for k, v in fv["verdict_transitions"].items()), "",
            f"Truly adjacent changes-requested pairs: {fv['adjacent_cr_cr_prs'] or 'none'}", "",
            fv["note"]]
    return "\n".join(out)


def main() -> int:
    ap = argparse.ArgumentParser(description="Attribute release-window wall-clock time to its holder.")
    ap.add_argument("--since-tag")
    ap.add_argument("--since-date")
    ap.add_argument("--base", help="Base branch to measure against (default: auto-detect).")
    ap.add_argument("--limit", type=int, default=200)
    ap.add_argument("--pr", type=int, help="Attribute a single PR and print its segments.")
    ap.add_argument("--format", choices=("md", "json"), default="md")
    args = ap.parse_args()

    if args.since_tag or args.since_date:
        tag = args.since_tag or "custom"
        since = parse_iso(args.since_date) if args.since_date else parse_iso(
            run_cmd(["git", "log", "-1", "--format=%aI", args.since_tag]).strip())
    else:
        tag, since = latest_release_tag()
    base = args.base or detect_base_branch()

    listing = json.loads(run_cmd([
        "gh", "pr", "list", "--state", "all", "--limit", str(args.limit),
        "--json", "number,title,state,url,createdAt,mergedAt,closedAt,labels",
        "--search", f"merged:>={since.strftime('%Y-%m-%d')} OR created:>={since.strftime('%Y-%m-%d')}"]))
    prs = [p for p in listing if parse_iso(p.get("createdAt")) and parse_iso(p["createdAt"]) >= since]
    if not prs:
        print("No PRs in window.", file=sys.stderr)
        return 1

    if args.pr:
        pr = fetch_pr(args.pr)
        a = attribute(pr)
        print(json.dumps(a, indent=2))
        return 0

    report = build_report(tag, since, base, prs)
    attributions = report.pop("_attributions")
    if args.format == "json":
        report["pr_segments"] = attributions
        print(json.dumps(report, indent=2))
    else:
        print(render_md(report))
    return 0


if __name__ == "__main__":
    sys.exit(main())