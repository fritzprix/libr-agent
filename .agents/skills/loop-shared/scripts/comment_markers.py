"""Shared parsing for worker-loop and gatekeeper-loop PR comment markers."""
from __future__ import annotations

import re

# Loop markers must appear at the very start of the comment (ignoring optional UTF-8 BOM).
START_MARKER = re.compile(
    r"^(?:\ufeff)?\s*<!--\s*(gatekeeper-loop|worker-loop):\s*(.*?)\s*-->"
)

NEEDS_OWNER_LABEL = "needs-owner"
WORKER_DONE_LABEL = "worker:done"
# Besides `me` (the owner and the loops may share one account), only a
# repository owner, member, or collaborator counts as the owner.
OWNER_ASSOCIATIONS = frozenset({"OWNER", "MEMBER", "COLLABORATOR"})

# Fixed marker kinds (issue #2994). A marker with another kind or verdict is ignored.
GATEKEEPER_VERDICTS = frozenset({"changes-requested", "approve", "clean", "escalate"})
WORKER_KINDS = frozenset({"response", "needs-owner"})


def _login(comment: dict) -> str:
    return (comment.get("author") or {}).get("login") or ""


def is_owner_author(login: str, association: str | None, me: str) -> bool:
    """True when the author is `me` or a repository owner, member, or collaborator."""
    return login == me or association in OWNER_ASSOCIATIONS


def _fields(marker_text: str) -> dict[str, str]:
    return dict(kv.split("=", 1) for kv in marker_text.split() if "=" in kv)


def parse_markers(comments: list[dict], me: str) -> tuple[list[dict], list[dict]]:
    """(gatekeeper verdict markers, worker markers), oldest first, written by `me` only.

    Each entry has the marker fields (`verdict`, `head`, `round`, ...) and the
    comment `createdAt` and `url`. Worker entries also have `kind` and `body`.
    """
    verdicts: list[dict] = []
    worker: list[dict] = []
    for comment in comments:
        match = START_MARKER.match(comment.get("body") or "")
        if _login(comment) != me or not match:
            continue
        entry = {**_fields(match.group(2)), "createdAt": comment["createdAt"], "url": comment.get("url")}
        if match.group(1) == "gatekeeper-loop":
            if entry.get("verdict") in GATEKEEPER_VERDICTS:
                verdicts.append(entry)
            continue
        kind = (match.group(2).split() or [""])[0]
        if kind in WORKER_KINDS:
            worker.append({**entry, "kind": kind, "body": comment.get("body") or ""})
    return verdicts, worker


def owner_comments(comments: list[dict], me: str, since: str | None = None) -> list[dict]:
    """Unmarked, non-bot comments from the owner (or `me`) newer than `since`."""
    found = []
    for c in comments:
        login = _login(c)
        if login.endswith("[bot]") or START_MARKER.match(c.get("body") or ""):
            continue
        if not is_owner_author(login, c.get("authorAssociation"), me):
            continue
        if since is None or c["createdAt"] > since:
            found.append({"author": login, "createdAt": c["createdAt"], "url": c.get("url")})
    return found


def owner_answer(comments: list[dict], me: str) -> dict | None:
    """The first owner comment after the latest worker `needs-owner` marker, or None."""
    _, worker = parse_markers(comments, me)
    asked = [w["createdAt"] for w in worker if w["kind"] == "needs-owner"]
    if not asked:
        return None
    answers = owner_comments(comments, me, asked[-1])
    return answers[0] if answers else None
