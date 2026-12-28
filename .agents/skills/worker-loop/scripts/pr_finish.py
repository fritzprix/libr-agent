#!/usr/bin/env python3
"""Deterministic PR handoff gate for worker-loop before adding `worker:done`.

Verifies the checks that gatekeeper-loop requires on every PR submission:
1. Local HEAD matches the PR's remote `headRefOid` (no unpushed commits).
2. No merge commits in `origin/<base>..HEAD` (rebase only, never merge base).
3. UI changes have a passed `UI snapshot` run at HEAD, a valid path-scoped
   ancestor reuse (`--reuse-ui-snapshot SHA`), or `--ui-not-producible`.
4. Rust changes have a passed `Build check` run at HEAD, or a valid
   path-scoped ancestor reuse (`--reuse-build-check SHA`, optionally with
   `--fmt-only` when the diff is rustfmt-only).
5. When the latest gatekeeper verdict is `changes-requested`, either posts a
   canonical `<!-- worker-loop: response round=R head=SHA -->` comment from
   `--response-file` or verifies one already exists for the current HEAD.
6. Adds the `worker:done` label (`gh pr edit N --add-label worker:done`).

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

import ci_checks  # noqa: E402
import comment_markers  # noqa: E402
import pr_state  # noqa: E402

UI_SNAPSHOT_PATHS = ("src/", ".github/ui-snapshot.yaml", "scripts/ci-ui-snapshot.mjs")
BUILD_CHECK_PATHS = ("src-tauri/Cargo.toml", "src-tauri/Cargo.lock", "src-tauri/src/")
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


def _is_ancestor(wt: Path, ancestor: str, head: str = "HEAD") -> bool:
    result = subprocess.run(
        ["git", "-C", str(wt), "merge-base", "--is-ancestor", ancestor, head],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    return result.returncode == 0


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


def needs_ui_snapshot(files: list[str]) -> bool:
    for path in files:
        norm = path.replace("\\", "/").lstrip("./")
        if norm in (".github/ui-snapshot.yaml", "scripts/ci-ui-snapshot.mjs"):
            return True
        if norm.startswith("src/") and not norm.startswith("src/locales/"):
            return True
    return False


def needs_build_check(files: list[str]) -> bool:
    for path in files:
        norm = path.replace("\\", "/").lstrip("./")
        if norm in ("src-tauri/Cargo.toml", "src-tauri/Cargo.lock") or norm.startswith("src-tauri/src/"):
            return True
    return False


def workflow_passed_at_head(pr: dict, workflow_name: str, *, per_target: bool = False) -> bool:
    rollup = pr.get("statusCheckRollup") or []
    matching = [c for c in rollup if c.get("workflowName") == workflow_name]
    selected = ci_checks.per_target_checks(matching) if per_target else ci_checks.effective_checks(matching)
    return bool(selected) and all(ci_checks.check_state(c) == "SUCCESS" for c in selected)


def format_response_body(raw_body: str, round_num: str, head_sha: str) -> str:
    cleaned = _LEADING_WORKER_MARKER.sub("", raw_body).strip()
    header = f"<!-- worker-loop: response round={round_num} head={head_sha} -->"
    return f"{header}\n\n{cleaned}\n" if cleaned else f"{header}\n"


def _diff_paths(wt: Path, rev_range: str, paths: tuple[str, ...] = ()) -> list[str]:
    cmd = ["diff", "--name-only", rev_range]
    if paths:
        cmd.extend(["--", *paths])
    out = _git(wt, *cmd)
    return [line.strip() for line in out.splitlines() if line.strip()]


def finish_pr(
    pr_number: int,
    wt: Path,
    *,
    response_body: str | None = None,
    reuse_ui_snapshot: str | None = None,
    ui_not_producible: bool = False,
    reuse_build_check: str | None = None,
    fmt_only_build_reuse: bool = False,
    dry_run: bool = False,
    run_git=_git,
    check_ancestor=_is_ancestor,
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

    diff_out = run_git(wt, "diff", "--name-only", f"{base_ref}...HEAD")
    changed = [line.strip() for line in diff_out.splitlines() if line.strip()]

    if needs_ui_snapshot(changed):
        if workflow_passed_at_head(pr, pr_state.SNAPSHOT_WORKFLOW) or ui_not_producible:
            pass
        elif reuse_ui_snapshot:
            if not check_ancestor(wt, reuse_ui_snapshot, "HEAD"):
                errors.append(f"--reuse-ui-snapshot {reuse_ui_snapshot} is not an ancestor of HEAD")
            else:
                ui_diff = run_git(wt, "diff", "--name-only", f"{reuse_ui_snapshot}..HEAD", "--", *UI_SNAPSHOT_PATHS)
                if ui_diff.strip():
                    errors.append(
                        f"--reuse-ui-snapshot {reuse_ui_snapshot} is invalid: UI paths changed since that commit"
                    )
        else:
            errors.append(
                "UI files changed but no passing `UI snapshot` run at HEAD "
                "(dispatch ui-snapshot.yml, pass --reuse-ui-snapshot <ancestor-sha>, or pass --ui-not-producible)"
            )

    if needs_build_check(changed):
        if workflow_passed_at_head(pr, pr_state.BUILD_CHECK_WORKFLOW, per_target=True):
            pass
        elif reuse_build_check:
            if not check_ancestor(wt, reuse_build_check, "HEAD"):
                errors.append(f"--reuse-build-check {reuse_build_check} is not an ancestor of HEAD")
            elif not fmt_only_build_reuse:
                rust_diff = run_git(wt, "diff", "--name-only", f"{reuse_build_check}..HEAD", "--", *BUILD_CHECK_PATHS)
                if rust_diff.strip():
                    errors.append(
                        f"--reuse-build-check {reuse_build_check} is invalid: Rust paths changed since that commit "
                        "(pass --fmt-only only for rustfmt-only diffs verified with pnpm rust:fmt:check)"
                    )
        else:
            errors.append(
                "Rust files changed but no passing `Build check` run at HEAD "
                "(dispatch build-check.yml or pass --reuse-build-check <ancestor-sha>)"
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
    parser.add_argument("--reuse-ui-snapshot", default=None, help="Ancestor SHA with a green UI snapshot run")
    parser.add_argument("--ui-not-producible", action="store_true", help="UI evidence is verified not producible")
    parser.add_argument("--reuse-build-check", default=None, help="Ancestor SHA with a green Build check run")
    parser.add_argument("--fmt-only", action="store_true", help="With --reuse-build-check: diff is rustfmt-only")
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
            reuse_ui_snapshot=args.reuse_ui_snapshot,
            ui_not_producible=args.ui_not_producible,
            reuse_build_check=args.reuse_build_check,
            fmt_only_build_reuse=args.fmt_only,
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
