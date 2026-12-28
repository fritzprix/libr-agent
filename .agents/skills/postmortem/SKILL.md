---
name: postmortem
description: >
  Analyze PR processing since the last release tag (focusing on worker-loop and gatekeeper-loop
  activity) to diagnose systemic bottlenecks across CI, dev tools, and workflow. Inspects
  long-thread PRs and delayed PRs, pinpoints why rounds and lead times grew, and distills the
  Top 3 high-leverage priority improvements rather than narrow one-off fixes. Use when asked for a
  release postmortem, PR processing retrospective, worker-loop/gatekeeper-loop audit, long-thread
  or delayed PR analysis, or CI/dev-tool/workflow bottleneck review. Triggers on: "postmortem",
  "PR postmortem", "last release 이후 PR 분석", "PR 지체 분석", "긴 스레드 PR 분석",
  "worker-loop gatekeeper-loop 분석", "릴리스 회고", "PR 처리 개선점".
---

# Release PR Postmortem

Analyze PR throughput and review friction since the last stable release tag, specifically auditing how `worker-loop`, `gatekeeper-loop`, CI, and dev tools interact. Read-only by default: do not edit source code or mutate GitHub PRs/issues unless the user explicitly asks to act on the findings.

## Workflow

### Step 1: Collect PR Metrics Since Last Release

For the quantitative layer — wall-clock time attributed to each holder, phase-gap distributions, review latency vs queue depth, CI run forensics, and base-branch churn — use the `release-window-audit` skill:

```bash
python3 .agents/skills/release-window-audit/scripts/audit_release_window.py
python3 .agents/skills/release-window-audit/scripts/audit_ci_runs.py --jobs-deep --base-churn
```

Read its `references/interpretation-rules.md` before drawing conclusions.

`scripts/collect_pr_metrics.py` below adds the per-PR friction tags and the ranked long-thread / delayed tables that Step 2 deep-dives.

Run `scripts/collect_pr_metrics.py` to scan all merged and open PRs since the latest `vX.Y.Z` tag (ignoring `nightly-*`).

Bash:

```bash
python3 .agents/skills/postmortem/scripts/collect_pr_metrics.py --top 8
```

PowerShell:

```powershell
python3 .agents/skills/postmortem/scripts/collect_pr_metrics.py --top 8
```

Useful flags:

- `--since-tag v0.9.34` or `--since-date 2026-12-01` — override the release window
- `--top 10` — expand the ranked long-thread / delayed tables
- `--include-closed` — include closed-unmerged PRs (helpful for detecting abandoned/superseded work)
- `--format json` — emit raw metrics JSON for custom slicing

Review the Aggregate KPIs, Friction Signal Frequency (`gk-streak`, `multi-round`, `multi-clean`, `ui-snapshot-posts`, `build-check-churn`, `ci-failures/reruns`, `disputed-G`, `escalated/needs-owner`, `merge-wait`), and the ranked tables.

### Step 2: Deep-Dive Long-Thread & Delayed PRs

Select the top 5–8 PRs covering both **longest threads** and **longest lead times** (including stalled open PRs). For each selected PR:

1. Dump its compact chronological timeline with event gaps:
   ```bash
   python3 .agents/skills/postmortem/scripts/collect_pr_metrics.py --pr <N>
   ```
2. Inspect the actual comments where rounds spiked or time stalled:
   ```bash
   gh pr view <N> --comments
   ```
3. Verify any suspected systemic cause in the actual repo files before stating it as fact:
   - CI: `.github/workflows/ci.yml`, `.github/workflows/build-check.yml`, `.github/workflows/ui-snapshot.yml`, `.github/ui-snapshot.yaml`
   - Dev tools & loop scripts: `.agents/skills/loop-shared/scripts/pr_state.py`, `ci_checks.py`, `worker-loop/scripts/*`, `gatekeeper-loop/scripts/*`, `scripts/ci-ui-snapshot.mjs`
   - Workflow rules: `.agents/skills/worker-loop/SKILL.md`, `.agents/skills/gatekeeper-loop/SKILL.md`

### Step 3: Classify & Synthesize Top 3 Priority Improvements

Read [references/analysis-rubric.md](references/analysis-rubric.md) for the CI / Dev Tools / Workflow taxonomy, anti-patterns, prioritization criteria, and report template.

Follow these strict synthesis rules:

- **Evidence over intuition**: Back every claim with PR numbers (`#N`), counts/durations from Step 1–2, and exact `file:line` citations in workflows, scripts, or loop skills.
- **Systemic, not narrow**: Reject single-PR tweaks or vague advice. Group recurring friction across multiple PRs into root-cause mechanisms.
- **Exactly Top 3 Priorities** (unless the data clearly supports only 2): Rank by `frequency × time/round cost × fix leverage`, keep each proposal KISS-aligned, and name the exact files/workflows/scripts to change and the measurable expected impact.

### Step 4: Deliver the Postmortem

Output the report following the template in [references/analysis-rubric.md](references/analysis-rubric.md). If the user requests a saved file, write it under `.libragent/work/` (git-ignored) unless they specify another path.
