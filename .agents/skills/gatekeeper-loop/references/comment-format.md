# Comment protocol

Worker and gatekeeper share one GitHub account, and GitHub rejects Approve and Request changes on your own PR. Every loop comment starts with a hidden marker on its first line. `loop-shared/scripts/pr_state.py` (both loops) only reads markers on comments by the authenticated user (`loop-shared/scripts/comment_markers.py`). A marker with an unknown kind or verdict is ignored.

- Gatekeeper verdicts (`verdict=`): `changes-requested`, `approve`, `clean`, `escalate`.
- Worker kinds (first word after `worker-loop:`): `response`, `needs-owner`. Informational markers such as `<!-- worker-loop: ui-snapshot -->` are intentionally ignored by `pr_state.py` (they do not trigger owner-comment or response transitions); never invent ad-hoc kinds like `address-gatekeeper` in place of `response`.

## Gatekeeper markers

`head` is the full SHA you reviewed. `base` is the PR base branch at review time. `round` starts at 1 and counts verdicts after the last `escalate` (`clean` is not a round).

```markdown
<!-- gatekeeper-loop: round=2 verdict=changes-requested head=<sha> base=<branch> -->

## Gatekeeper · round 2 · Changes requested

Scope: <what the PR claims and whether the diff does it>

### Required

- **G2.1** `src-tauri/src/agent/tool_approvals.rs:212` — <problem>. Expected: <fix or acceptance check>.
- **G1.1** (kept) `src/a.ts:40` — <why the decline does not hold>. Expected: <fix>.

### Suggestions (non-blocking)

- **S2.1** <optional improvement>

### Previous findings

- G1.2 fixed in <short-sha> · G1.3 decline accepted (<reason>)
```

```markdown
<!-- gatekeeper-loop: verdict=clean head=<sha> base=<branch> -->

## Gatekeeper · reviewed clean · CI starts now

### Requirements

| Requirement                                                           | Evidence                                       | Status         |
| --------------------------------------------------------------------- | ---------------------------------------------- | -------------- |
| <requirement from the linked issue, earlier G item, or owner comment> | `<file>:<line>` or <run URL or attached image> | met or not met |
```

```markdown
<!-- gatekeeper-loop: round=3 verdict=approve head=<sha> base=<branch> -->

## Gatekeeper · round 3 · Approve

CI passed at <short-sha> on every job.

### Requirements

<the Requirements table of the review, with current status>
```

```markdown
<!-- gatekeeper-loop: round=4 verdict=escalate head=<sha> base=<branch> -->

## Gatekeeper · round 4 · Needs owner decision

<the declined items or the security or intent question, both positions with file:line, and the decision needed>
```

## Code quality score

Every verdict ends with this block:

```markdown
### Code quality score

Total **<sum>/100**.

- **Correctness incl. boundary conditions (<n>/30)** — `<file>:<line>` — <one-line rationale>.
- **Tests exercise the real production code path (<n>/20)** — `<file>:<line>` — <one-line rationale>.
- **Simplicity (KISS/YAGNI) (<n>/15)** — `<file>:<line>` — <one-line rationale>.
- **Readability and naming (<n>/15)** — `<file>:<line>` — <one-line rationale>.
- **Error handling and robustness (<n>/10)** — `<file>:<line>` — <one-line rationale>.
- **Scope discipline (<n>/10)** — `<file>:<line>` — <one-line rationale>.
```

## Worker response

The worker posts one `response` for each `changes-requested` verdict, after its push, with the same round number, and then adds `worker:done`. The label gives the PR back to the gatekeeper; a `response` marker whose `head` matches the current head and is newer than the verdict is also recognized as the answer (#3540). It is the only worker answer kind. Answer every `G` item on its own line, in this form. The queue counts `declined` per item id.

```markdown
<!-- worker-loop: response round=2 head=<new-sha> -->

## Worker response · round 2

- **G2.1** fixed in <short-sha> — <one line>
- **G1.1** declined — <reason from the code, the issue scope, or project rules>
```

## Labels

| Label                          | Meaning                                                                                                                         |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------- |
| `gatekeeper:changes-requested` | The latest verdict requests changes.                                                                                            |
| `gatekeeper:review-clean`      | Review is clean at the head. Adding it starts PR CI. The gatekeeper removes and adds it again for each clean verdict.           |
| `gatekeeper:approved`          | Approved at the head. A human merges.                                                                                           |
| `gatekeeper:needs-human`       | Loop-skill, security-sensitive PR, or approved with verified `UI evidence: not producible`. A human checks it before the merge. |
| `gatekeeper:escalated`         | The owner decides. The owner's next comment makes the PR `review`.                                                              |
| `worker:done`                  | The worker pushed or answered after the last verdict. The gatekeeper removes it with every verdict.                             |

Unmarked comments from the owner (or the shared account) after the last gatekeeper marker make the PR `review`, except after `changes-requested` without `worker:done` and without a `response` marker at the head: then the worker reads them while it addresses the verdict.
