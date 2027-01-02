# Postmortem Analysis Rubric & Report Template

## Contents

1. [Three-Lens Root-Cause Taxonomy](#1-three-lens-root-cause-taxonomy)
2. [Long-Thread & Delay Investigation Checklist](#2-long-thread--delay-investigation-checklist)
3. [Selecting the Top 3 Priority Improvements](#3-selecting-the-top-3-priority-improvements)
4. [Report Template](#4-report-template)

---

## 1. Three-Lens Root-Cause Taxonomy

Classify every recurring bottleneck into one (or a primary + secondary) of these three lenses:

### A. CI (`.github/workflows/`, runner environment, gates)

- **Constraint — intentional `review-clean` CI gate**: `ci.yml` deliberately gates PR jobs on `gatekeeper:review-clean` to prevent GitHub Actions runner congestion. Do **not** recommend running `ci.yml` or new GH Actions jobs on `pull_request: [opened, synchronize]`; instead, treat post-`clean` failures (`multi-clean`) as a **local preflight / Dev Tools** gap so wasted 3-OS CI runs are eliminated without adding runner load.
- **Flaky or OS-specific runner failures**: Windows/macOS/Linux drift in `ci.yml`, `build-check.yml`, or `ui-snapshot.yml`, requiring repeated manual reruns.
- **Snapshot & artifact ergonomics**: `ui-snapshot.yml` runner limits (viewport, scroll, WebView2/CDP behavior, missing screens in `.github/ui-snapshot.yaml`), or slow artifact round-trips.
- **Unnecessary reruns**: Exact-head invalidation forcing redundant 3-OS `ui-snapshot.yml` or `build-check.yml` runs after unrelated commits (e.g., formatting or non-UI test fixes).

### B. Dev Tools (`scripts/`, `pnpm rust:*`, `loop-shared`, local harnesses)

- **Local vs CI parity gaps**: Issues only caught on CI (e.g., cross-OS Rust build errors, integration test harness setup differences, snapshot layout differences) because no fast local preflight catches them.
- **Loop script state-machine & ergonomics**: Bugs or blind spots in `.agents/skills/loop-shared/scripts/pr_state.py`, `worker-loop/scripts/*`, or `gatekeeper-loop/scripts/*` (e.g., `gk-streak` re-reviewing intermediate commits before `worker:done`, stale label handling, lease timeouts, worktree/rebase friction).
- **Evidence & diagnostics tooling**: Lack of one-command helpers to validate `.github/ui-snapshot.yaml`, inspect failed CI logs, or verify requirements before posting `worker:done`.

### C. Workflow (`worker-loop` / `gatekeeper-loop` protocol, issue quality, handoffs)

- **Protocol ping-pong / `G`-item churn**: Repeated `changes-requested` rounds caused by ambiguous acceptance criteria, strictness mismatch, or incomplete worker checklists before adding `worker:done`.
- **Escalation & owner bottlenecks**: Frequent `gatekeeper:escalated` / `needs-owner` stalls waiting for human decisions, or long post-approval `merge-wait` delays.
- **Disputed findings (`kept` / `declined` `G` items)**: Worker and gatekeeper disagreeing on scope, rubric rules, or "not producible" UI evidence.
- **Issue-to-PR contract gaps**: `producer-loop` / human issues lacking concrete verification criteria or citing stale `file:line`, forcing mid-PR redesigns.

---

## 2. Long-Thread & Delay Investigation Checklist

For each selected PR (typically the top 5–8 longest-thread PRs and top 5–8 most-delayed PRs, deduplicated):

1. Run `python3 .agents/skills/postmortem/scripts/collect_pr_metrics.py --pr <N>` to inspect the chronological event table and `+Gap` durations.
2. Read the actual turning-point comments with `gh pr view <N> --comments` (do not guess from titles or friction tags alone).
3. Answer three concrete questions per PR:
   - **Why did the thread grow?** (e.g., `gk-streak` on WIP pushes, 3 rounds of `ui-snapshot` framing fixes, disputed `G1.1`, CI failure after `clean`).
   - **Where did wall-clock time go?** (TTFR, worker turnaround, CI wait/rerun, escalation wait for owner, or post-approval merge wait).
   - **Which systemic mechanism allowed this?** Cite exact `file:line` in `.github/workflows/*`, `scripts/*`, `.agents/skills/worker-loop/*`, `.agents/skills/gatekeeper-loop/*`, or `.agents/skills/loop-shared/*` when the root cause lives in repo automation.

---

## 3. Selecting the Top 3 Priority Improvements

**Anti-patterns to reject:**

- Single-PR fixes (e.g., "fix test X in PR #3484" or "adjust one CSS selector in `.github/ui-snapshot.yaml`").
- Vague advice ("communicate better", "write better tests", "make CI faster").
- Micro-optimizations affecting only 1–2 PRs when 20+ PRs suffer from a structural bottleneck.
- Adding new GitHub Actions jobs on `pull_request: [opened, synchronize]` (violates the intentional `gatekeeper:review-clean` gate designed to avoid GH CI runner congestion; shift cheap checks **locally** instead).
- Over-engineered distributed/heavyweight systems (respect LibrAgent KISS/YAGNI).

**Selection criteria for Top 3:**

1. **Breadth (frequency)**: Affects a large share of PRs in the release window (cite `N / M` PRs and % of total delay or review rounds).
2. **Severity (time & round cost)**: Directly drives multi-round threads, `gk-streak` / `multi-clean` churn, or multi-hour stalls.
3. **Leverage (systemic fix)**: A focused change to CI workflow, dev tooling, or `worker-loop`/`gatekeeper-loop` state machine/rules that prevents an entire class of delays going forward.

Each of the Top 3 MUST include:

- **Lens**: `CI` | `Dev Tools` | `Workflow` (or primary + secondary)
- **Problem & Evidence**: Exact metrics, PR numbers (`#N`), and cited repo `file:line`
- **Root Cause**: Why the current mechanism creates the failure mode
- **Proposed Change**: Concrete, KISS-aligned design (files/scripts/workflows to change)
- **Expected Impact**: Measurable target (e.g., eliminate `gk-streak`, cut `multi-clean` rate by X%, reduce median CR rounds)

---

## 4. Report Template

```markdown
# Release Postmortem: PR Processing Since `<tag>`

## 1. Executive Summary

- **Window**: `<tag>` (`YYYY-MM-DD`) to `HEAD` (`YYYY-MM-DD`) — `N` PRs (`X` merged, `Y` open; `Z` loop-managed)
- **Key Metrics**: Median lead time `...`, p90 `...`, median/max thread length `...`, avg CR rounds `...`, escalations `...`
- **Core Diagnosis**: 2–3 sentences summarizing the dominant systemic bottlenecks across `worker-loop`, `gatekeeper-loop`, CI, and dev tools.

## 2. Long-Thread & Delayed PR Deep Dive

| PR     | Comments | CR / Clean / Esc | Lead Time | Primary Delay Driver  | Lens                      |
| ------ | -------: | :--------------: | --------: | --------------------- | ------------------------- |
| `#...` |      ... |       ...        |       ... | Concrete 1-line cause | CI / Dev Tools / Workflow |

### Notable Case Studies (3–5 PRs)

- **PR `#...` (`<title>`)**: Timeline breakdown (where hours and rounds went) + systemic takeaway.

## 3. Systemic Findings by Dimension

### 3.1 CI

- Evidence-backed patterns (with PR counts and workflow `file:line`).

### 3.2 Dev Tools

- Evidence-backed patterns (with PR counts and script `file:line`).

### 3.3 Workflow (`worker-loop` & `gatekeeper-loop`)

- Evidence-backed patterns (with PR counts and skill/script `file:line`).

## 4. Top 3 Priority Improvements

### Priority 1: <Short, Systemic Title> `[Lens]`

- **Evidence**: ...
- **Root Cause**: ...
- **Concrete Proposal**: ...
- **Expected Impact**: ...

### Priority 2: <Short, Systemic Title> `[Lens]`

...

### Priority 3: <Short, Systemic Title> `[Lens]`

...
```
