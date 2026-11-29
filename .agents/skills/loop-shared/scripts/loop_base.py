#!/usr/bin/env python3
"""Base branch of a loop: record it once at loop start, sync it before and after work.

The base is the branch of the checkout where the loop was started. `record`
stores that branch and checkout once. Ticks never read the base again from a
worktree. `sync` fetches the base and fast-forwards the recorded checkout. When
the checkout is on another branch or cannot fast-forward, `sync` stops: the
loop escalates instead of guessing.

Usage:
  loop_base.py record --loop worker-loop     # at loop start, in the launch checkout
  loop_base.py show --loop worker-loop       # print the recorded base branch
  loop_base.py sync --loop worker-loop       # before and after work

Exit codes: 0 OK, 3 error (no record, git failure), 5 sync stopped (escalate).
State: `<repo>/.libragent/work/loop-base.json` ($LOOP_STATE_DIR overrides the directory).
"""
from __future__ import annotations

import argparse
import json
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
    """No base is recorded, or a git command failed."""


class SyncStopped(RuntimeError):
    """The checkout cannot fast-forward to the remote base."""


def _git(cwd: Path | None, *args: str) -> subprocess.CompletedProcess:
    cmd = ["git", *(["-C", str(cwd)] if cwd else []), *args]
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8")


def state_file() -> Path:
    env = os.environ.get("LOOP_STATE_DIR")
    if env:
        return Path(env) / "loop-base.json"
    out = _git(None, "rev-parse", "--path-format=absolute", "--git-common-dir")
    if out.returncode != 0:
        raise BaseError(f"not in a git repository: {out.stderr.strip()}")
    common = Path(out.stdout.strip())
    root = common.parent if common.name == ".git" else common
    return root / ".libragent" / "work" / "loop-base.json"


def _load() -> dict:
    path = state_file()
    return json.loads(path.read_text(encoding="utf-8")) if path.is_file() else {}


def record(loop: str, checkout: Path | None = None) -> dict:
    """Store the current branch of `checkout` (default: this checkout) as the loop base."""
    top = _git(checkout, "rev-parse", "--show-toplevel")
    branch = _git(checkout, "branch", "--show-current")
    if top.returncode != 0 or branch.returncode != 0:
        raise BaseError(f"cannot read the checkout: {(top.stderr or branch.stderr).strip()}")
    if not branch.stdout.strip():
        raise BaseError("the checkout is on a detached HEAD; start the loop from a branch")
    entry = {"branch": branch.stdout.strip(), "checkout": top.stdout.strip()}
    data = _load()
    data[loop] = entry
    path = state_file()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    return entry


def recorded(loop: str) -> dict:
    entry = _load().get(loop)
    if not entry:
        raise BaseError(f"no base recorded for {loop}; run `loop_base.py record --loop {loop}` at loop start")
    return entry


def sync(loop: str) -> str:
    """Fetch the base and fast-forward the recorded checkout. Never merges or resets."""
    entry = recorded(loop)
    branch, checkout = entry["branch"], Path(entry["checkout"])
    fetch = _git(checkout, "fetch", "origin", branch, "--quiet")
    if fetch.returncode != 0:
        raise BaseError(f"git fetch origin {branch} failed: {fetch.stderr.strip()}")
    current = _git(checkout, "branch", "--show-current").stdout.strip()
    if current != branch:
        raise SyncStopped(f"{checkout} is on '{current or 'detached HEAD'}', not the loop base {branch}")
    merge = _git(checkout, "merge", "--ff-only", "--quiet", f"origin/{branch}")
    if merge.returncode != 0:
        raise SyncStopped(f"{branch} cannot fast-forward to origin/{branch}: {merge.stderr.strip()}")
    sha = _git(checkout, "rev-parse", "--short", "HEAD").stdout.strip()
    return f"BASE {branch} {sha}"


def gate_sync(loop: str) -> int | None:
    """Loop gate helper: None when the tick may go on, else the exit code."""
    if os.environ.get(SKIP_SYNC_ENV):
        return None
    try:
        print(sync(loop), file=sys.stderr)
        return None
    except SyncStopped as e:
        print(f"BASE SYNC STOPPED: {e}", file=sys.stderr)
        return EXIT_SYNC_STOPPED
    except BaseError as e:
        print(f"BASE ERROR: {e}", file=sys.stderr)
        return EXIT_ERROR


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", choices=["record", "show", "sync"])
    parser.add_argument("--loop", required=True, help="worker-loop, gatekeeper-loop, or producer-loop")
    args = parser.parse_args(argv)
    try:
        if args.command == "record":
            print(f"BASE {record(args.loop)['branch']}")
        elif args.command == "show":
            print(recorded(args.loop)["branch"])
        else:
            print(sync(args.loop))
        return EXIT_OK
    except SyncStopped as e:
        print(f"BASE SYNC STOPPED: {e}", file=sys.stderr)
        return EXIT_SYNC_STOPPED
    except BaseError as e:
        print(f"BASE ERROR: {e}", file=sys.stderr)
        return EXIT_ERROR


if __name__ == "__main__":
    sys.exit(main())
