---
name: release-window-audit
description: >
  Measure everything that landed between the last stable release tag and HEAD of the base
  branch, then produce an evidence-backed list of enhancements and improvements. Attributes
  wall-clock time to the holder that caused each wait (reviewer, CI, worker, human merge),
  profiles CI run outcomes and runner waste, detects base-branch churn that invalidates CI,
  and separates real friction from measurement artifacts. Use when asked to analyze the work
  from the last release to the base HEAD, audit loop throughput, find where release-cycle time
  actually went, rank improvement priorities, or quantify CI waste and review latency.
  Triggers: "release window audit", "analyze works from last release to head", "last release
  부터 HEAD까지 분석", "릴리스 이후 작업 분석", "where did the time go", "measure loop
  throughput", "audit CI waste", "list improvements from this release", "enhancement list",
  "time attribution postmortem", "what slowed the loops down".
---

# Release Window Audit

Measure the work between the last stable `vX.Y.Z` tag and HEAD of the base branch, attribute
every hour of latency to the holder that caused it, and turn the result into a ranked list of
improvements. Read-only: never edit source or mutate GitHub unless asked to act.

This skill owns the **measurement**. For the written report template and the Top 3 synthesis
rules, pair it with the `postmortem` skill.

## Workflow

### Step 1: Attribute the window's wall-clock time

Run the audit engine. It defaults to the latest stable tag and auto-detects the base branch.

```bash
python3 .agents/skills/release-window-audit/scripts/audit_release_window.py
```

Override the window or base when needed:

```bash
python3 .agents/skills/release-window-audit/scripts/audit_release_window.py \
  --since-tag v0.9.37 --base dev/0.9.x
```

Read four things from the output:

1. **Time attribution** — the ranked buckets. This is the headline. The top bucket is where
   the leverage is.
2. **Phase gaps** — median / p90 / max for open→first review, clean→approve, approve→merge,
   each with its worst offenders.
3. **TTFR vs queue depth** — if latency rises with the number of open PRs, the constraint is
   review _capacity_, not review quality.
4. **Friction-tag validation** — the gatekeeper verdict transitions and the count of truly
   adjacent `changes-requested` pairs. Quote this number, never the raw streak.

Drill into a single PR when a bucket needs explaining:

```bash
python3 .agents/skills/release-window-audit/scripts/audit_release_window.py --pr 3529
```

### Step 2: Profile CI runs and base churn

```bash
python3 .agents/skills/release-window-audit/scripts/audit_ci_runs.py --jobs-deep --base-churn
```

`--jobs-deep` fetches jobs per run (slower, many more API calls) and yields the per-OS
failure rate, failure shape, failed step names, the **same-SHA recovery test**, and duplicate
dispatch counts. `--base-churn` measures base velocity and finds base-merge commits that
violated the rebase-only rule.

Target a different workflow with `--workflow "<name substring>"`. Emit JSON with
`--format json` for further slicing.

### Step 3: Interpret before proposing

Read [references/interpretation-rules.md](references/interpretation-rules.md) before writing
any conclusion. It covers how to read the attribution table, how to separate real churn from
measurement artifacts, the deterministic-vs-flaky CI test, the project constraints that bound
every recommendation, and the evidence standard.

The two rules that most change the answer:

- **Run the same-SHA recovery test before proposing retries.** Near-zero recovery means
  failures are deterministic per head; the fix is earlier detection, not a retry policy.
- **Respect the `gatekeeper:review-clean` CI gate.** Do not propose new Actions jobs on
  `pull_request: [opened, synchronize]`. Shift cheap checks into
  `scripts/worker-preflight.mjs` instead.

### Step 4: Deep-dive the named outliers

The scripts name the worst offenders. For each, read the actual thread and verify the
suspected cause against repo files before stating it:

```bash
python3 .agents/skills/postmortem/scripts/collect_pr_metrics.py --pr <N>
gh pr view <N> --comments
```

Verify root causes in: `.github/workflows/ci.yml`, `.github/workflows/ui-snapshot.yml`,
`.github/workflows/build-check.yml`, `scripts/ci-ui-snapshot.mjs`,
`scripts/worker-preflight.mjs`, `.agents/skills/loop-shared/scripts/*`,
`.agents/skills/worker-loop/SKILL.md`, `.agents/skills/gatekeeper-loop/SKILL.md`.

Cover **both** ends of the distribution — the longest threads and the longest delays. They
usually have different causes, and a single fix rarely serves both.

### Step 5: List the improvements

Produce **exactly three** enhancements unless the data supports only two. Rank by
`frequency × time cost × fix leverage`. Each entry needs a lens (`CI` / `Dev Tools` /
`Workflow`), evidence with `file:line`, the root-cause mechanism, a concrete KISS proposal
naming the files to change, and a measurable expected impact tied to a number from Step 1 or 2.

Close with a measurement-caveats section naming any signal in your own tooling that
over- or under-reports.

## Output

Deliver in chat. Write a file under `.libragent/work/` only when the user asks for a saved
copy. For the report skeleton and the full anti-pattern list, follow the `postmortem`
skill's `references/analysis-rubric.md`.
