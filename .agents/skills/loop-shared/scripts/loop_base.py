#!/usr/bin/env python3
"""Loop base: the current branch of the main checkout. Read it each tick; sync it fast-forward only.

The main checkout is the worktree that owns the shared git directory
(`git rev-parse --git-common-dir`), so every worktree of the repository gets
the same base. `sync` fetches the base and fast-forwards the main checkout.
It never merges, rebases, or resets. When the main checkout is on a detached
HEAD, or cannot fast-forward, `sync` stops and the tick stops.

Usage:
  loop_base.py show    # print the base branch
  loop_base.py sync    # before and after work: prints `BASE <branch> <sha>`

Exit codes: 0 OK, 3 error (not a repository, detached HEAD, git failure), 5 sync stopped.
"""
from __future__ import annotations

import argparse
import os
import subprocess
import sys
from pathlib import Path

EXIT_OK = 0
EXIT_ERROR = 3
EXIT_SYNC_STOPPED = 5
# Tests set this so a loop gate does not touch git; the CLI never skips.
SKIP_SYNC_ENV = "LOOP_BASE_SYNC_SKIP"


class BaseError(RuntimeError):
    """Not a repository, a detached main checkout, or a git failure."""


class SyncStopped(RuntimeError):
    """The main checkout cannot fast-forward to the remote base."""


def _git(cwd: Path | None, *args: str) -> subprocess.CompletedProcess:
    cmd = ["git", *(["-C", str(cwd)] if cwd else []), *args]
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8")


def main_checkout(cwd: Path | None = None) -> Path:
    """The worktree that owns the shared git directory."""
    out = _git(cwd, "rev-parse", "--path-format=absolute", "--git-common-dir")
    if out.returncode != 0:
        raise BaseError(f"not in a git repository: {out.stderr.strip()}")
    return Path(out.stdout.strip()).parent


def base(cwd: Path | None = None) -> tuple[str, Path]:
    """(base branch, main checkout). The branch is read now, not stored."""
    checkout = main_checkout(cwd)
    branch = _git(checkout, "branch", "--show-current")
    if branch.returncode != 0:
        raise BaseError(f"cannot read {checkout}: {branch.stderr.strip()}")
    if not branch.stdout.strip():
        raise BaseError(f"the main checkout {checkout} is on a detached HEAD; switch it to the base branch")
    return branch.stdout.strip(), checkout


def sync(cwd: Path | None = None) -> str:
    """Fetch the base and fast-forward the main checkout."""
    branch, checkout = base(cwd)
    fetch = _git(checkout, "fetch", "origin", branch, "--quiet")
    if fetch.returncode != 0:
        raise BaseError(f"git fetch origin {branch} failed: {fetch.stderr.strip()}")
    merge = _git(checkout, "merge", "--ff-only", "--quiet", f"origin/{branch}")
    if merge.returncode != 0:
        raise SyncStopped(f"{branch} in {checkout.name} cannot fast-forward to origin/{branch}: {merge.stderr.strip()}")
    sha = _git(checkout, "rev-parse", "--short", "HEAD").stdout.strip()
    return f"BASE {branch} {sha}"


def gate_sync() -> int | None:
    """Loop gate helper: None when the tick may go on, else the exit code."""
    if os.environ.get(SKIP_SYNC_ENV):
        return None
    return _run(lambda: print(sync(), file=sys.stderr))


def _run(action) -> int | None:
    try:
        action()
        return None
    except SyncStopped as e:
        print(f"BASE SYNC STOPPED: {e}", file=sys.stderr)
        return EXIT_SYNC_STOPPED
    except BaseError as e:
        print(f"BASE ERROR: {e}", file=sys.stderr)
        return EXIT_ERROR


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", choices=["show", "sync"])
    args = parser.parse_args(argv)
    action = (lambda: print(base()[0])) if args.command == "show" else (lambda: print(sync()))
    return _run(action) or EXIT_OK


if __name__ == "__main__":
    sys.exit(main())
