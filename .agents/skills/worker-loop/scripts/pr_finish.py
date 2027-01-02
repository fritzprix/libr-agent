#!/usr/bin/env python3
"""Deterministic PR handoff gate for worker-loop before adding `worker:done`.

Verifies the handoff conditions on every PR submission:
1. Local HEAD matches the PR's remote `headRefOid` (no unpushed commits).
2. No merge commits in `origin/<base>..HEAD` (rebase only, never merge base).
3. When the latest gatekeeper verdict is `changes-requested`, either posts a
   canonical `<!-- worker-loop: response round=R head=SHA -->` comment from
   `--response-file` or verifies one already exists for the current HEAD.
4. Adds the `worker:done` label (`gh pr edit N --add-label worker:done`).

Whether a UI change has its `UI snapshot` run, and a Rust change its
`Build check` run, is the worker's duty and the gatekeeper's review, not this gate.

Exit codes:
  0 - finished (or dry-run passed)
  1 - gate check failed (fix the reported issue before handing back)
  3 - git or GitHub CLI lookup error
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

_LOOP_SHARED = Path(__file__).resolve().parents[2] / "loop-shared" / "scripts"
if str(_LOOP_SHARED) not in sys.path:
    sys.path.insert(0, str(_LOOP_SHARED))

import comment_markers  # noqa: E402
import pr_state  # noqa: E402

_LEADING_WORKER_MARKER = re.compile(r"^(?:\ufeff)?\s*<!--\s*worker-loop:.*?-->\s*", re.DOTALL)


class FinishError(RuntimeError):
    pass


def _git(wt: Path, *args: str) -> str:
    result = subprocess.run(
        ["git", "-C", str(wt), *args],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    if result.returncode != 0:
        raise FinishError(f"git {' '.join(args)} failed: {result.stderr.strip()}")
    return result.stdout.strip()


def _gh_comment(pr_number: int, body: str) -> None:
    result = subprocess.run(
        ["gh", "pr", "comment", str(pr_number), "--body-file", "-"],
        input=body,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    if result.returncode != 0:
        raise pr_state.GhError(f"gh pr comment {pr_number} failed: {result.stderr.strip()}")


def format_response_body(raw_body: str, round_num: str, head_sha: str) -> str:
    cleaned = _LEADING_WORKER_MARKER.sub("", raw_body).strip()
    header = f"<!-- worker-loop: response round={round_num} head={head_sha} -->"
    return f"{header}\n\n{cleaned}\n" if cleaned else f"{header}\n"


def finish_pr(
    pr_number: int,
    wt: Path,
    *,
    response_body: str | None = None,
    dry_run: bool = False,
    run_git=_git,
    run_gh=None,
    post_comment=_gh_comment,
) -> tuple[int, list[str]]:
    gh = run_gh or pr_state.gh
    pr = json.loads(gh("pr", "view", str(pr_number), "--json", pr_state.PR_FIELDS))
    me = gh("api", "user", "--jq", ".login").strip()

    head_sha = pr.get("headRefOid") or ""
    base_ref = f"origin/{pr.get('baseRefName') or ''}"
    local_head = run_git(wt, "rev-parse", "HEAD")

    errors: list[str] = []
    if local_head != head_sha:
        errors.append(
            f"local HEAD ({local_head[:10]}) does not match PR remote head ({head_sha[:10]}); push first"
        )

    merges_out = run_git(wt, "rev-list", "--merges", f"{base_ref}..HEAD")
    merges = [m.strip() for m in merges_out.splitlines() if m.strip()]
    if merges:
        errors.append(
            f"branch has {len(merges)} merge commit(s) vs {base_ref}: {', '.join(m[:10] for m in merges)}; "
            f"rebase onto {base_ref} instead of merging"
        )

    verdicts, worker_markers = comment_markers.parse_markers(pr.get("comments") or [], me)
    last = verdicts[-1] if verdicts else None

    needs_response = last is not None and last.get("verdict") == "changes-requested"
    round_num = str(last.get("round") or "1") if last else "1"

    if needs_response and response_body is None and not pr_state.has_response_for_head(worker_markers, last, pr):
        errors.append(
            f"latest verdict is changes-requested (round {round_num}) without a canonical response marker at HEAD; "
            "pass --response-file <path>"
        )

    if errors:
        return 1, errors

    actions: list[str] = []
    if response_body is not None:
        formatted = format_response_body(response_body, round_num, head_sha)
        if dry_run:
            actions.append(f"[dry-run] would post canonical response (round={round_num} head={head_sha[:10]})")
        else:
            post_comment(pr_number, formatted)
            actions.append(f"posted canonical response (round={round_num} head={head_sha[:10]})")

    if dry_run:
        actions.append(f"[dry-run] would run: gh pr edit {pr_number} --add-label worker:done")
    else:
        gh("pr", "edit", str(pr_number), "--add-label", comment_markers.WORKER_DONE_LABEL)
        actions.append(f"FINISHED pr:{pr_number} head={head_sha[:10]} label={comment_markers.WORKER_DONE_LABEL}")
    return 0, actions


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--pr", type=int, required=True, help="PR number")
    parser.add_argument("--wt", type=Path, default=Path("."), help="Worktree path (default: current directory)")
    parser.add_argument("--response-file", type=Path, default=None, help="File containing worker response body")
    parser.add_argument("--dry-run", action="store_true", help="Validate gates without commenting or labeling")
    args = parser.parse_args(argv)

    response_body = None
    if args.response_file is not None:
        try:
            response_body = args.response_file.read_text(encoding="utf-8")
        except OSError as e:
            sys.stderr.write(f"pr_finish error reading --response-file: {e}\n")
            return 3

    try:
        code, messages = finish_pr(
            args.pr,
            args.wt,
            response_body=response_body,
            dry_run=args.dry_run,
        )
    except (FinishError, pr_state.GhError, json.JSONDecodeError) as e:
        sys.stderr.write(f"pr_finish error: {e}\n")
        return 3

    stream = sys.stderr if code != 0 else sys.stdout
    for msg in messages:
        prefix = "GATE FAILED: " if code != 0 else ""
        print(f"{prefix}{msg}", file=stream)
    return code


if __name__ == "__main__":
    sys.exit(main())
