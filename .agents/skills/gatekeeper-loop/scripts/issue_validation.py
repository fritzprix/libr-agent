#!/usr/bin/env python3
"""Validate open issues for gatekeeper-loop.

Usage:
  issue_validation.py next
      -> JSON of the oldest open issue without `validated`, `rejected`, or
         `approved` (with or without `auto:producer`) whose author is the owner
         or a collaborator, or `NONE` (exit 1).
  issue_validation.py judge N --verdict validated|rejected --reason-file F
      -> add the verdict label and append the reason and evidence to the issue body.

The gatekeeper only judges validity. This script never adds `approved`, closes issues,
comments, or changes any label other than `validated` / `rejected`.

Only issues opened by the owner or a collaborator are validated: `next` skips an
eligible issue from any other author, and `judge` refuses it without changing it.
"""
from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "loop-shared" / "scripts"))

from comment_markers import is_owner_author  # noqa: E402

PRODUCER_LABEL = "auto:producer"
APPROVED_LABEL = "approved"
VERDICTS = ("validated", "rejected")
# Labels meaning the issue was already dealt with: the two verdicts plus
# `approved` (#3616). An issue is eligible while it carries none of them.
JUDGED_LABELS = (*VERDICTS, APPROVED_LABEL)
TASK_LABEL_PREFIX = "auto:"
SECTION_MARKER = "<!-- gatekeeper-loop: issue-validation verdict={verdict} -->"


class GhError(RuntimeError):
    pass


def gh(*args: str, stdin: str | None = None) -> str:
    result = subprocess.run(["gh", *args], input=stdin, capture_output=True, text=True, encoding="utf-8")
    if result.returncode != 0:
        raise GhError(f"gh {' '.join(args[:3])} failed: {result.stderr.strip()}")
    return result.stdout


def owner_login() -> str:
    """The login of the current GitHub account (`me`)."""
    return gh("api", "user", "--jq", ".login").strip()


def author_is_owner(number: int, me: str) -> bool:
    """True when the author of issue `number` is `me` or an owner association."""
    issue = json.loads(gh("api", f"repos/{{owner}}/{{repo}}/issues/{number}") or "{}")
    login = ((issue.get("user") or {}).get("login")) or ""
    return is_owner_author(login, issue.get("author_association"), me)


def label_names(issue: dict) -> list[str]:
    return [label.get("name", "") for label in issue.get("labels") or []]


def producer_task(labels: list[str]) -> str:
    tasks = [name[len(TASK_LABEL_PREFIX):] for name in labels
             if name.startswith(TASK_LABEL_PREFIX) and name != PRODUCER_LABEL]
    return tasks[0] if tasks else "unknown"


def is_unjudged_issue(labels: list[str]) -> bool:
    """Eligible when none of `validated`, `rejected`, or `approved` is present.

    The `auto:producer` label no longer gates eligibility (#3616): every open
    issue is validated, regardless of how it was filed.
    """
    return not any(label in labels for label in JUDGED_LABELS)


def format_issue_comments(raw_comments: list[dict]) -> list[dict]:
    formatted = []
    for c in raw_comments or []:
        author = (c.get("author") or {}).get("login") or ""
        formatted.append({
            "author": author,
            "createdAt": c.get("createdAt") or "",
            "body": c.get("body") or "",
        })
    return formatted


def next_issue() -> dict | None:
    out = gh("issue", "list", "--state", "open",
             "--json", "number,title,labels,createdAt,comments", "--limit", "100")
    candidates = [issue for issue in json.loads(out or "[]")
                  if is_unjudged_issue(label_names(issue))]
    if not candidates:
        return None
    candidates.sort(key=lambda issue: (issue.get("createdAt") or "", issue["number"]))
    me = owner_login()
    oldest = next((issue for issue in candidates if author_is_owner(issue["number"], me)), None)
    if oldest is None:
        return None
    labels = label_names(oldest)
    return {
        "number": oldest["number"],
        "title": oldest.get("title", ""),
        "task": producer_task(labels),
        "labels": labels,
        "comments": format_issue_comments(oldest.get("comments") or []),
    }


def judge(number: int, verdict: str, reason: str) -> dict:
    if verdict not in VERDICTS:
        raise ValueError(f"verdict must be one of {VERDICTS}")
    if not reason.strip():
        raise ValueError("reason and evidence are required")
    issue = json.loads(gh("issue", "view", str(number), "--json", "number,state,labels,body") or "{}")
    labels = label_names(issue)
    if issue.get("state") != "OPEN":
        raise ValueError(f"issue #{number} is not open")
    if not is_unjudged_issue(labels):
        raise ValueError(
            f"issue #{number} already has a verdict or `{APPROVED_LABEL}` "
            f"(labels: {', '.join(labels) or 'none'})"
        )
    if not author_is_owner(number, owner_login()):
        raise ValueError(
            f"issue #{number} is from an author who is not the owner or a collaborator"
        )

    body = (issue.get("body") or "").rstrip()
    section = (f"{SECTION_MARKER.format(verdict=verdict)}\n"
               f"## Gatekeeper validation: {verdict}\n\n{reason.strip()}\n")
    # --body-file - keeps long bodies under the Windows command-line limit.
    gh("issue", "edit", str(number), "--body-file", "-", stdin=f"{body}\n\n{section}")
    existing = {item["name"] for item in json.loads(gh("label", "list", "--limit", "200", "--json", "name") or "[]")}
    if verdict not in existing:
        gh("label", "create", verdict, "--description", "Set by gatekeeper-loop issue validation")
    gh("issue", "edit", str(number), "--add-label", verdict)

    return {"issue": number, "task": producer_task(labels), "verdict": verdict}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("next")
    judge_parser = sub.add_parser("judge")
    judge_parser.add_argument("number", type=int)
    judge_parser.add_argument("--verdict", required=True, choices=VERDICTS)
    judge_parser.add_argument("--reason-file", required=True, type=Path)
    args = parser.parse_args(argv)

    try:
        if args.command == "next":
            issue = next_issue()
            if issue is None:
                print("NONE")
                return 1
            print(json.dumps(issue, ensure_ascii=False, indent=2))
            return 0

        reason = args.reason_file.read_text(encoding="utf-8")
        result = judge(args.number, args.verdict, reason)
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return 0
    except (GhError, ValueError, OSError) as e:
        sys.stderr.write(f"issue_validation error: {e}\n")
        return 3


if __name__ == "__main__":
    sys.exit(main())
