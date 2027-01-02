#!/usr/bin/env python3
"""Collect PR processing metrics for worker-loop & gatekeeper-loop postmortems.

Cross-platform (Python 3 stdlib only). Requires `git` and authenticated `gh` CLI.

Examples:
  python3 .agents/skills/postmortem/scripts/collect_pr_metrics.py
  python3 .agents/skills/postmortem/scripts/collect_pr_metrics.py --since-tag v0.9.34 --top 10
  python3 .agents/skills/postmortem/scripts/collect_pr_metrics.py --format json
  python3 .agents/skills/postmortem/scripts/collect_pr_metrics.py --pr 3484
"""

from __future__ import annotations

import argparse
import json
import re
import statistics
import subprocess
import sys
from collections import Counter
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
from typing import Any

GATEKEEPER_RE = re.compile(r"<!--\s*gatekeeper-loop:([^>]+?)-->", re.IGNORECASE)
WORKER_RE = re.compile(r"<!--\s*worker-loop:([^>]+?)-->", re.IGNORECASE)
KV_RE = re.compile(r"(\w+)=([^\s]+)")
G_ITEM_RE = re.compile(r"\*\*G(\d+\.\d+)\*\*")
KEPT_RE = re.compile(r"\*\*G(\d+\.\d+)\*\*\s*\(kept\)", re.IGNORECASE)
DECLINED_RE = re.compile(r"\*\*G(\d+\.\d+)\*\*\s+declined", re.IGNORECASE)
SCORE_RE = re.compile(r"Total\s+\*\*(\d+)/100\*\*")
RUN_URL_RE = re.compile(r"actions/runs/(\d+)")


def run_cmd(cmd: list[str]) -> str:
    proc = subprocess.run(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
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


def fmt_hours(hours: float | None) -> str:
    if hours is None:
        return "-"
    if hours < 1.0:
        return f"{int(round(hours * 60))}m"
    if hours < 48.0:
        return f"{hours:.1f}h"
    return f"{hours / 24.0:.1f}d"


def detect_latest_release_tag() -> tuple[str, datetime]:
    out = run_cmd(["git", "tag", "--sort=-creatordate", "--list", "v*"])
    tags = [line.strip() for line in out.splitlines() if line.strip() and not line.strip().startswith("nightly-")]
    semver_tags = [t for t in tags if re.match(r"^v\d+\.\d+\.\d+", t)]
    if not semver_tags:
        raise RuntimeError("No stable release tag matching vX.Y.Z found. Pass --since-tag or --since-date.")
    tag = semver_tags[0]
    ts = run_cmd(["git", "log", "-1", "--format=%aI", tag]).strip()
    dt = parse_iso(ts)
    if dt is None:
        raise RuntimeError(f"Could not parse timestamp for tag {tag}: {ts}")
    return tag, dt


def get_tag_date(tag: str) -> datetime:
    ts = run_cmd(["git", "log", "-1", "--format=%aI", tag]).strip()
    dt = parse_iso(ts)
    if dt is None:
        raise RuntimeError(f"Could not parse timestamp for tag {tag}: {ts}")
    return dt


def parse_comment_event(comment: dict[str, Any]) -> dict[str, Any]:
    body = comment.get("body") or ""
    created_at = parse_iso(comment.get("createdAt"))
    author = (comment.get("author") or {}).get("login") or "unknown"
    first_line = body.splitlines()[0] if body else ""

    gk = GATEKEEPER_RE.search(first_line) or GATEKEEPER_RE.search(body[:300])
    wk = WORKER_RE.search(first_line) or WORKER_RE.search(body[:300])

    event: dict[str, Any] = {
        "at": created_at,
        "author": author,
        "kind": "owner_or_other",
        "verdict": None,
        "round": None,
        "g_items": sorted(set(G_ITEM_RE.findall(body))),
        "kept_items": sorted(set(KEPT_RE.findall(body))),
        "declined_items": sorted(set(DECLINED_RE.findall(body))),
        "score": None,
        "ci_runs": sorted(set(RUN_URL_RE.findall(body))),
        "mentions_ui_snapshot": "ui snapshot" in body.lower() or "ui-snapshot" in body.lower(),
        "mentions_build_check": "build check" in body.lower() or "build-check" in body.lower(),
        "mentions_ci_fail": any(
            kw in body.lower() for kw in ("ci fail", "failed", "failing", "re-run", "rerun", "flaky", "timed out", "timeout")
        ),
        "snippet": "",
    }

    score_m = SCORE_RE.search(body)
    if score_m:
        event["score"] = int(score_m.group(1))

    if gk:
        attrs = dict(KV_RE.findall(gk.group(1)))
        event["kind"] = "gatekeeper"
        event["verdict"] = attrs.get("verdict", "unknown")
        if "round" in attrs and attrs["round"].isdigit():
            event["round"] = int(attrs["round"])
    elif wk:
        raw = wk.group(1).strip()
        parts = raw.split()
        subkind = parts[0] if parts else "unknown"
        attrs = dict(KV_RE.findall(raw))
        event["kind"] = f"worker:{subkind}"
        if "round" in attrs and attrs["round"].isdigit():
            event["round"] = int(attrs["round"])

    # Build a compact 1-line summary snippet (skipping HTML comments and empty lines)
    for line in body.splitlines():
        s = line.strip()
        if not s or s.startswith("<!--"):
            continue
        event["snippet"] = s[:120]
        break

    return event


def analyze_pr(pr: dict[str, Any], now: datetime) -> dict[str, Any]:
    created_at = parse_iso(pr.get("createdAt"))
    merged_at = parse_iso(pr.get("mergedAt"))
    closed_at = parse_iso(pr.get("closedAt"))
    state = pr.get("state") or "UNKNOWN"
    labels = sorted(lbl.get("name", "") for lbl in (pr.get("labels") or []) if lbl.get("name"))
    commits = pr.get("commits") or []
    comments = pr.get("comments") or []
    reviews = pr.get("reviews") or []

    events = [parse_comment_event(c) for c in comments]
    events.sort(key=lambda e: e["at"] or datetime.min.replace(tzinfo=timezone.utc))

    gk_events = [e for e in events if e["kind"] == "gatekeeper"]
    wk_events = [e for e in events if e["kind"].startswith("worker:")]
    owner_events = [e for e in events if e["kind"] == "owner_or_other"]

    changes_req = [e for e in gk_events if e["verdict"] == "changes-requested"]
    clean_verdicts = [e for e in gk_events if e["verdict"] == "clean"]
    approves = [e for e in gk_events if e["verdict"] == "approve"]
    escalates = [e for e in gk_events if e["verdict"] == "escalate"]

    wk_responses = [e for e in wk_events if e["kind"] == "worker:response"]
    wk_ui_snap = [e for e in wk_events if e["kind"] == "worker:ui-snapshot"]
    wk_needs_owner = [e for e in wk_events if e["kind"] == "worker:needs-owner"]

    end_time = merged_at or (closed_at if state == "CLOSED" else now)
    lead_time_h = (end_time - created_at).total_seconds() / 3600.0 if (created_at and end_time) else None

    first_gk_at = gk_events[0]["at"] if gk_events else None
    last_approve_at = approves[-1]["at"] if approves else None

    ttfr_h = (first_gk_at - created_at).total_seconds() / 3600.0 if (created_at and first_gk_at) else None
    review_loop_end = last_approve_at or end_time
    review_loop_h = (
        (review_loop_end - first_gk_at).total_seconds() / 3600.0 if (first_gk_at and review_loop_end) else None
    )
    merge_wait_h = (
        (end_time - last_approve_at).total_seconds() / 3600.0 if (last_approve_at and end_time) else None
    )

    rounds = [e["round"] for e in gk_events if e["round"] is not None]
    max_round = max(rounds) if rounds else 0

    all_g = sorted({g for e in gk_events for g in e["g_items"]})
    kept_g = sorted({g for e in gk_events for g in e["kept_items"]})
    declined_g = sorted({g for e in wk_events for g in e["declined_items"]})
    scores = [e["score"] for e in gk_events if e["score"] is not None]

    ui_snap_mentions = sum(1 for e in events if e["mentions_ui_snapshot"])
    build_check_mentions = sum(1 for e in events if e["mentions_build_check"])
    ci_fail_mentions = sum(1 for e in events if e["mentions_ci_fail"])
    unique_runs = sorted({r for e in events for r in e["ci_runs"]})

    # Detect consecutive gatekeeper verdicts without an intervening worker response or owner comment
    max_gk_streak = 0
    cur_gk_streak = 0
    for e in events:
        if e["kind"] == "gatekeeper":
            cur_gk_streak += 1
            if cur_gk_streak > max_gk_streak:
                max_gk_streak = cur_gk_streak
        elif e["kind"] in ("worker:response", "worker:needs-owner", "owner_or_other"):
            cur_gk_streak = 0

    # Detect friction tags for quick grouping
    friction: list[str] = []
    if len(changes_req) >= 2:
        friction.append(f"multi-round({len(changes_req)}x-CR)")
    if max_gk_streak >= 2:
        friction.append(f"gk-streak({max_gk_streak}x)")
    if len(clean_verdicts) >= 2:
        friction.append(f"multi-clean({len(clean_verdicts)}x)")
    if escalates or wk_needs_owner or "needs-owner" in labels or "gatekeeper:escalated" in labels:
        friction.append("escalated/needs-owner")
    if kept_g or declined_g:
        friction.append(f"disputed-G({len(kept_g)}kept/{len(declined_g)}decl)")
    if len(wk_ui_snap) >= 2:
        friction.append(f"ui-snapshot-posts({len(wk_ui_snap)})")
    elif ui_snap_mentions >= 3:
        friction.append(f"ui-snapshot-refs({ui_snap_mentions})")
    if build_check_mentions >= 2:
        friction.append("build-check-churn")
    if ci_fail_mentions >= 2:
        friction.append("ci-failures/reruns")
    if merge_wait_h is not None and merge_wait_h >= 12.0:
        friction.append(f"merge-wait({fmt_hours(merge_wait_h)})")

    return {
        "number": pr["number"],
        "title": pr.get("title", ""),
        "state": state,
        "url": pr.get("url", ""),
        "created_at": pr.get("createdAt"),
        "merged_at": pr.get("mergedAt"),
        "labels": labels,
        "commit_count": len(commits),
        "comment_count": len(comments),
        "review_count": len(reviews),
        "thread_total": len(comments) + len(reviews),
        "gatekeeper_verdicts": len(gk_events),
        "changes_requested": len(changes_req),
        "clean_count": len(clean_verdicts),
        "approve_count": len(approves),
        "escalate_count": len(escalates),
        "worker_responses": len(wk_responses),
        "worker_ui_snapshots": len(wk_ui_snap),
        "worker_needs_owner": len(wk_needs_owner),
        "owner_comments": len(owner_events),
        "max_round": max_round,
        "max_gk_streak": max_gk_streak,
        "g_item_count": len(all_g),
        "kept_g_count": len(kept_g),
        "declined_g_count": len(declined_g),
        "first_score": scores[0] if scores else None,
        "last_score": scores[-1] if scores else None,
        "ci_run_mentions": len(unique_runs),
        "ui_snapshot_mentions": ui_snap_mentions,
        "build_check_mentions": build_check_mentions,
        "ci_fail_mentions": ci_fail_mentions,
        "lead_time_hours": round(lead_time_h, 2) if lead_time_h is not None else None,
        "ttfr_hours": round(ttfr_h, 2) if ttfr_h is not None else None,
        "review_loop_hours": round(review_loop_h, 2) if review_loop_h is not None else None,
        "merge_wait_hours": round(merge_wait_h, 2) if merge_wait_h is not None else None,
        "friction": friction,
    }


def dump_pr_timeline(pr_number: int) -> str:
    fields = "number,title,state,url,createdAt,mergedAt,closedAt,labels,commits,comments,reviews"
    raw = run_cmd(["gh", "pr", "view", str(pr_number), "--json", fields])
    pr = json.loads(raw)

    timeline: list[tuple[datetime, str, str]] = []
    created_at = parse_iso(pr.get("createdAt"))
    if created_at:
        timeline.append((created_at, "PR_OPEN", pr.get("title", "")))

    for c in pr.get("commits") or []:
        dt = parse_iso(c.get("committedDate") or c.get("authoredDate"))
        if dt:
            sha = (c.get("oid") or "")[:7]
            timeline.append((dt, f"COMMIT {sha}", (c.get("messageHeadline") or "")[:100]))

    for cm in pr.get("comments") or []:
        ev = parse_comment_event(cm)
        if not ev["at"]:
            continue
        if ev["kind"] == "gatekeeper":
            tag = f"GK r{ev['round'] or '-'} {ev['verdict']}"
            extras = []
            if ev["g_items"]:
                extras.append("G=" + ",".join(ev["g_items"]))
            if ev["kept_items"]:
                extras.append("kept=" + ",".join(ev["kept_items"]))
            if ev["score"] is not None:
                extras.append(f"score={ev['score']}")
            detail = " | ".join(extras) if extras else ev["snippet"]
        elif ev["kind"].startswith("worker:"):
            tag = f"WK {ev['kind'].split(':', 1)[1]}" + (f" r{ev['round']}" if ev["round"] else "")
            extras = []
            if ev["declined_items"]:
                extras.append("declined=" + ",".join(ev["declined_items"]))
            if ev["ci_runs"]:
                extras.append(f"runs={len(ev['ci_runs'])}")
            detail = (" | ".join(extras) + " — " if extras else "") + ev["snippet"]
        else:
            tag = f"COMMENT ({ev['author']})"
            detail = ev["snippet"]
        timeline.append((ev["at"], tag, detail[:130]))

    merged_at = parse_iso(pr.get("mergedAt"))
    if merged_at:
        timeline.append((merged_at, "PR_MERGED", ""))
    elif pr.get("state") == "CLOSED":
        closed_at = parse_iso(pr.get("closedAt"))
        if closed_at:
            timeline.append((closed_at, "PR_CLOSED", ""))

    timeline.sort(key=lambda item: item[0])

    lines = [
        f"# PR #{pr['number']} Timeline — {pr.get('title', '')}",
        f"- State: `{pr.get('state')}` | URL: {pr.get('url', '')}",
        f"- Labels: {', '.join(l.get('name', '') for l in (pr.get('labels') or [])) or '(none)'}",
        "",
        "| UTC Time | Gap | Event | Summary |",
        "| --- | --- | --- | --- |",
    ]
    prev_dt: datetime | None = None
    for dt, kind, detail in timeline:
        gap = f"+{fmt_hours((dt - prev_dt).total_seconds() / 3600.0)}" if prev_dt else "-"
        prev_dt = dt
        safe_detail = detail.replace("|", "\\|")
        lines.append(f"| {dt.strftime('%Y-%m-%d %H:%M')} | {gap} | `{kind}` | {safe_detail} |")

    return "\n".join(lines)


def percentile(values: list[float], p: float) -> float | None:
    if not values:
        return None
    s = sorted(values)
    idx = (len(s) - 1) * p
    lo = int(idx)
    hi = min(lo + 1, len(s) - 1)
    frac = idx - lo
    return s[lo] * (1 - frac) + s[hi] * frac


def format_markdown(
    since_label: str,
    since_dt: datetime,
    rows: list[dict[str, Any]],
    closed_unmerged: int,
    top_n: int,
) -> str:
    merged = [r for r in rows if r["state"] == "MERGED"]
    opened = [r for r in rows if r["state"] == "OPEN"]
    loop_prs = [r for r in rows if r["gatekeeper_verdicts"] > 0 or r["worker_responses"] > 0]

    lead_all = [r["lead_time_hours"] for r in merged if r["lead_time_hours"] is not None]
    comments_all = [r["thread_total"] for r in rows]
    cr_all = [r["changes_requested"] for r in loop_prs]
    merge_wait_all = [r["merge_wait_hours"] for r in merged if r["merge_wait_hours"] is not None]

    friction_counts = Counter()
    for r in rows:
        for f in r["friction"]:
            base = f.split("(")[0]
            friction_counts[base] += 1

    lines = [
        f"# PR Processing Metrics Since {since_label}",
        f"- Window start (UTC): `{since_dt.strftime('%Y-%m-%d %H:%M:%S')}Z`",
        f"- PRs analyzed: **{len(rows)}** (Merged: {len(merged)}, Open: {len(opened)}; excluded closed-unmerged: {closed_unmerged})",
        f"- Loop-managed PRs (with worker/gatekeeper markers): **{len(loop_prs)} / {len(rows)}**",
        "",
        "## Aggregate KPIs",
        f"- Merged lead time: median **{fmt_hours(statistics.median(lead_all) if lead_all else None)}**, "
        f"p90 **{fmt_hours(percentile(lead_all, 0.90))}**, max **{fmt_hours(max(lead_all) if lead_all else None)}**",
        f"- Post-approval merge wait (merged): median **{fmt_hours(statistics.median(merge_wait_all) if merge_wait_all else None)}**, "
        f"p90 **{fmt_hours(percentile(merge_wait_all, 0.90))}**",
        f"- Thread length (comments+reviews): median **{statistics.median(comments_all) if comments_all else 0:.0f}**, "
        f"max **{max(comments_all) if comments_all else 0}**",
        f"- Gatekeeper `changes-requested` per loop PR: avg **{(sum(cr_all) / len(cr_all)) if cr_all else 0:.2f}**, "
        f"PRs with >=2 CR rounds: **{sum(1 for x in cr_all if x >= 2)}**",
        f"- Escalations (`escalate` or `needs-owner`): **{sum(1 for r in rows if r['escalate_count'] > 0 or r['worker_needs_owner'] > 0)}** PRs",
        f"- Disputed `G` items (kept or declined): **{sum(1 for r in rows if r['kept_g_count'] > 0 or r['declined_g_count'] > 0)}** PRs",
        "",
        "## Friction Signal Frequency",
    ]
    if friction_counts:
        for sig, cnt in friction_counts.most_common():
            lines.append(f"- `{sig}`: {cnt} PRs")
    else:
        lines.append("- (no friction signals detected)")

    def pr_table(title: str, subset: list[dict[str, Any]]) -> list[str]:
        out = [
            "",
            f"## {title}",
            "| PR | State | Comments | Commits | CR / Clean / Esc | Lead | Review | MergeWait | Friction Signals | Title |",
            "| --- | --- | ---: | ---: | :---: | ---: | ---: | ---: | --- | --- |",
        ]
        for r in subset:
            t = r["title"].replace("|", "\\|")[:55]
            sig = ", ".join(r["friction"]) if r["friction"] else "-"
            out.append(
                f"| #{r['number']} | {r['state']} | {r['thread_total']} | {r['commit_count']} | "
                f"{r['changes_requested']} / {r['clean_count']} / {r['escalate_count']} | "
                f"{fmt_hours(r['lead_time_hours'])} | {fmt_hours(r['review_loop_hours'])} | "
                f"{fmt_hours(r['merge_wait_hours'])} | {sig} | {t} |"
            )
        return out

    by_thread = sorted(rows, key=lambda r: (r["thread_total"], r["changes_requested"], r["commit_count"]), reverse=True)[:top_n]
    by_delay = sorted(rows, key=lambda r: (r["lead_time_hours"] or 0.0), reverse=True)[:top_n]

    lines.extend(pr_table(f"Top {min(top_n, len(by_thread))} Longest-Thread PRs", by_thread))
    lines.extend(pr_table(f"Top {min(top_n, len(by_delay))} Most-Delayed PRs", by_delay))

    if opened:
        by_open = sorted(opened, key=lambda r: (r["lead_time_hours"] or 0.0), reverse=True)[:top_n]
        lines.extend(pr_table("Currently Open / In-Flight PRs", by_open))

    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="Collect PR metrics for postmortem analysis.")
    parser.add_argument("--since-tag", help="Git release tag to start window from (default: latest vX.Y.Z tag).")
    parser.add_argument("--since-date", help="ISO date/datetime (e.g. 2026-12-09) overriding --since-tag.")
    parser.add_argument("--limit", type=int, default=150, help="Max PRs to fetch from gh pr list (default: 150).")
    parser.add_argument("--top", type=int, default=8, help="Rows per ranked table in markdown mode (default: 8).")
    parser.add_argument("--include-closed", action="store_true", help="Include closed-unmerged PRs in rankings.")
    parser.add_argument("--format", choices=("md", "json"), default="md", help="Output format (default: md).")
    parser.add_argument("--pr", type=int, help="Dump compact chronological timeline for a single PR number.")
    args = parser.parse_args()

    try:
        if args.pr is not None:
            print(dump_pr_timeline(args.pr))
            return 0

        if args.since_date:
            since_dt = parse_iso(args.since_date if "T" in args.since_date else f"{args.since_date}T00:00:00Z")
            if since_dt is None:
                raise RuntimeError(f"Invalid --since-date: {args.since_date}")
            since_label = args.since_date
        elif args.since_tag:
            since_dt = get_tag_date(args.since_tag)
            since_label = args.since_tag
        else:
            since_label, since_dt = detect_latest_release_tag()

        # Phase 1: lightweight list to avoid GitHub GraphQL 500k node cap
        list_fields = "number,title,state,url,createdAt,mergedAt,closedAt,labels"
        raw = run_cmd(["gh", "pr", "list", "--state", "all", "--limit", str(args.limit), "--json", list_fields])
        prs = json.loads(raw)

        now = datetime.now(timezone.utc)
        target_numbers: list[int] = []
        closed_unmerged = 0

        for pr in prs:
            created_at = parse_iso(pr.get("createdAt"))
            merged_at = parse_iso(pr.get("mergedAt"))
            state = pr.get("state")

            in_window = (
                (created_at is not None and created_at >= since_dt)
                or (merged_at is not None and merged_at >= since_dt)
                or state == "OPEN"
            )
            if not in_window:
                continue

            if state == "CLOSED" and not args.include_closed:
                closed_unmerged += 1
                continue

            target_numbers.append(pr["number"])

        # Phase 2: fetch full comments/reviews/commits per PR in parallel
        detail_fields = "number,title,state,url,createdAt,mergedAt,closedAt,labels,commits,comments,reviews"

        def fetch_detail(num: int) -> dict[str, Any]:
            return json.loads(run_cmd(["gh", "pr", "view", str(num), "--json", detail_fields]))

        rows: list[dict[str, Any]] = []
        if target_numbers:
            with ThreadPoolExecutor(max_workers=6) as pool:
                futures = [pool.submit(fetch_detail, n) for n in target_numbers]
                for fut in as_completed(futures):
                    rows.append(analyze_pr(fut.result(), now))
            rows.sort(key=lambda r: r["number"], reverse=True)

        if args.format == "json":
            payload = {
                "since_label": since_label,
                "since_utc": since_dt.isoformat(),
                "excluded_closed_unmerged": closed_unmerged,
                "prs": rows,
            }
            print(json.dumps(payload, indent=2))
        else:
            print(format_markdown(since_label, since_dt, rows, closed_unmerged, args.top))
        return 0
    except Exception as exc:
        print(f"Error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
