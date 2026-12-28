# Interpretation Rules for Release-Window Audits

How to read audit output without fooling yourself. Raw numbers are not findings;
each section below converts a number into a defensible claim.

## Contents

1. [Reading the time-attribution table](#1-reading-the-time-attribution-table)
2. [Separating real churn from measurement artifacts](#2-separating-real-churn-from-measurement-artifacts)
3. [CI failure diagnosis: deterministic vs flaky](#3-ci-failure-diagnosis-deterministic-vs-flaky)
4. [Constraints that bound every recommendation](#4-constraints-that-bound-every-recommendation)
5. [Evidence standards](#5-evidence-standards)
6. [Anti-patterns to reject](#6-anti-patterns-to-reject)
7. [Writing the enhancement list](#7-writing-the-enhancement-list)

---

## 1. Reading the time-attribution table

The table splits wall-clock time by **who is being waited on**, not by who caused it.
Read it as a ranking, then interrogate the top bucket before proposing anything.

| Bucket          | Who holds the PR           | What a high value means                                                                                                                                          |
| --------------- | -------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `gatekeeper`    | The reviewer               | Review capacity is the constraint. Check whether latency scales with queue depth before blaming the reviewer's thoroughness.                                     |
| `ci-gatekeeper` | CI + reviewer verification | Each `clean` verdict is being made to wait for a full run. Check whether heads moved after `clean` (section: base churn) or runs are being wasted.               |
| `worker-fix`    | The worker                 | Review feedback is unclear or the worker is slow. The _smallest_ bucket in a healthy pipeline — if this dominates, the problem is issue quality, not throughput. |
| `human-merge`   | The owner                  | Approved work is queueing on one person. Look at the hour-of-day of the worst cases; an overnight cluster means a schedule problem, not a quality problem.       |

Rules:

- **Compare buckets, do not absolute-chase one number.** A 150h bucket is only a problem
  if it is the largest and is reducible.
- **Segments overlap.** A PR's total lead time is not the sum of its buckets. Report the
  share of _tracked_ latency and say so.
- **The `gatekeeper` bucket is an upper bound.** It spans every gap from a non-verdict event
  to the next verdict, so a long worker stall that happens before a review is charged to the
  reviewer. Before blaming review capacity, check whether the gap contains a commit push or
  a worker marker — if the worker went quiet, the wait is theirs. Verify with
  `--pr <N>` and the PR's commit timestamps.
- **Always pair a bucket with its median segment and `n`.** A large total driven by 3
  outliers is a different problem from a large total driven by 200 ordinary waits, and the
  fixes are opposite.

## 2. Separating real churn from measurement artifacts

Friction tags count _patterns_, not _problems_. Validate before acting.

- **`gk-streak` is mostly the designed handshake.** A `clean` verdict starts CI and an
  `approve` verdict follows it; two consecutive gatekeeper verdicts are normal. Only
  consecutive `changes-requested` pairs with **no intervening worker comment** are real
  churn. The audit script reports both — quote the adjacent count, never the raw streak.
- **`multi-clean` means heads moved, not that the reviewer flip-flopped.** Check whether
  the repeats are on the _same_ head (wasted re-run) or _new_ heads (legitimate re-CI).
  Only same-head repeats are pure waste.
- **Comment-marker coverage is incomplete.** `comment_markers.py` parses only `response`
  and `needs-owner` as worker kinds. `ui-snapshot`, `fix-ci`, `resolve-conflict`,
  `address-gatekeeper`, and `build-check` markers are not worker markers, so any count
  keyed on worker markers under-reports worker activity. Say so when it matters.
- **A tag with no time attached is not a finding.** Every claim must connect to a duration,
  a count of PRs, or runner hours.

## 3. CI failure diagnosis: deterministic vs flaky

The **same-SHA recovery test** is the single most valuable CI diagnostic:

- **~0 SHAs recovered** → failures are _deterministic per head_. Re-running is useless; a
  real fix plus a new head is required. The cost is the round trip, not the flake. Fix
  detection latency (local preflight), not retry policy.
- **Most SHAs recovered** → failures are _flaky_. Fix retry policy and OS-specific timing.

Do not skip this test. In the `v0.9.37` window 1 of 119 SHAs recovered, which ruled out
"just add retries" and pointed instead at a missing local check.

Corroborating signals:

- **Per-OS failure rate skew** (e.g. windows ≫ macos) means an environment problem, not a
  product bug. Do not "fix the app" for it.
- **A screen failing across several unrelated branches** means a shared resource is broken
  and every concurrent PR is paying for it. Find the commit that fixed it and count the
  runs burned before that.
- **Failure shape** (all-OS vs one-OS) separates product breakage from runner breakage.

## 4. Constraints that bound every recommendation

These are deliberate design choices. Violating them produces a technically correct
recommendation that the project will rightly reject.

- **`ci.yml` gates PR Test jobs on the `gatekeeper:review-clean` label.** Do _not_
  recommend adding GitHub Actions jobs triggered on `pull_request: [opened, synchronize]`;
  the gate exists to stop runner congestion. Shift cheap checks **locally** instead
  (`scripts/worker-preflight.mjs`).
- **Both loops are forbidden to merge.** Any proposal that merges automatically is a policy
  change the owner must opt into, not a bug fix. Frame it as such.
- **KISS / YAGNI.** This is a local single-user app. No distributed-system layers, no
  second ID or state for the same thing, no wrapper around a wrapper.
- **Prefer extending an existing rule over adding a new one.** If a reuse or scoping rule
  already exists for one job, the fix is usually to apply it to the job that lacks it, not
  to invent a parallel mechanism.

## 5. Evidence standards

Every claim in the final list needs all three:

1. **A number** — count, duration, or rate, with its `n`.
2. **Specifics** — PR numbers (`#3529`), commit SHAs, run IDs.
3. **A `file:line` citation** when the root cause lives in repo automation — workflow,
   script, or loop skill.

If you cannot produce all three, the claim is a hypothesis. Label it as one or drop it.

## 6. Anti-patterns to reject

- **Single-PR fixes.** "Fix the test in #3484" is not systemic.
- **Vague advice.** "Communicate better", "write better tests", "make CI faster".
- **Micro-optimizations** affecting 1–2 PRs when 20+ suffer the same structural cause.
- **New CI jobs on `pull_request`** (see section 4).
- **Recommendations that fight a deliberate constraint** without naming the trade-off.
- **Blanket strictness.** "Review harder" does not fix a queue-depth problem.

## 7. Writing the enhancement list

Produce **exactly three** improvements unless the data clearly supports only two. Rank by
`frequency × time cost × fix leverage`. Each entry must contain:

- **Lens** — `CI` | `Dev Tools` | `Workflow`.
- **Evidence** — the numbers, PR numbers, and `file:line` from section 5.
- **Root cause** — the _mechanism_ that lets the failure recur, not a restatement of it.
- **Concrete proposal** — named files/scripts/workflows to change, KISS-aligned.
- **Expected impact** — a measurable target tied to a number from the audit
  (e.g. "eliminate ~14 redundant full CI runs, ~12.6h runner time at the 54.1m median").

Then close with a short **measurement caveats** section naming any signal in your own
tooling that over- or under-reports, so the reader can discount it.
