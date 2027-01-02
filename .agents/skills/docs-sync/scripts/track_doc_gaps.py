#!/usr/bin/env python3
"""
track_doc_gaps.py - Track code changes since the last docs update and report
README / docs coverage gaps for new, removed, or changed entities.

Baseline modes:
  (default)   last commit that touched doc targets (README*.md, docs/, website/)
  --release   latest git tag
  --since REF explicit ref (commit, branch, or tag)

Entities extracted from the diff:
  bundled_skill   src-tauri/bundled_skills/<name>/
  builtin_server  src-tauri/src/mcp/builtin/<name>/
  feature         src/features/<name>/

Coverage tiers (case-insensitive, boundary-aware search):
  USER   root README*.md + docs/user/**   (what end users see)
  OTHER  remaining docs/**/*.md           (internal only)

Usage:
  python3 track_doc_gaps.py [--since REF] [--release] [--head REF]
                            [--worktree] [--json PATH]
"""

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

DOC_PATHSPECS = ["README*.md", "docs/", "website/"]
README_LANGS = ["de", "es", "fr", "ja", "ko", "pt", "zh"]
MAX_DOC_FILE_BYTES = 500_000

# kind -> (coverage-irrelevant?, suggested user-doc targets)
KIND_TARGETS = {
    "bundled_skill": [
        "docs/user/guides/skills.md",
        "docs/user/en/guides/skills.md",
        "README.md + README.ko.md (flagship features only)",
    ],
    "builtin_server": [
        "docs/user/guides/builtin-tools.md",
        "docs/user/en/guides/builtin-tools.md",
        "src-tauri/src/mcp/builtin/README.md (dev doc)",
    ],
    "feature": [
        "docs/user/guides/ (match the feature area)",
        "docs/architecture/ (if technical spec needed)",
    ],
}

ENTITY_DIRS = {
    "bundled_skill": "src-tauri/bundled_skills/",
    "builtin_server": "src-tauri/src/mcp/builtin/",
    "feature": "src/features/",
}

STATUS_RANK = {"D": 0, "M": 1, "R": 2, "A": 3}


def run_git(args, cwd):
    res = subprocess.run(
        ["git"] + args, cwd=cwd, capture_output=True, text=True
    )
    return res


def repo_root():
    res = run_git(["rev-parse", "--show-toplevel"], Path.cwd())
    if res.returncode != 0:
        sys.exit("error: not inside a git repository")
    return Path(res.stdout.strip())


def resolve_baseline(root, args):
    if args.since:
        res = run_git(["rev-parse", "--verify", args.since], root)
        if res.returncode != 0:
            sys.exit(f"error: --since ref not found: {args.since}")
        return args.since, "custom"
    if args.release:
        res = run_git(["describe", "--tags", "--abbrev=0"], root)
        if res.returncode != 0 or not res.stdout.strip():
            sys.exit("error: no release tags found; use --since instead")
        return res.stdout.strip(), "release"
    res = run_git(
        ["log", "-1", "--format=%H"] + ["--"] + DOC_PATHSPECS, root
    )
    if res.returncode != 0 or not res.stdout.strip():
        sys.exit(
            "error: no commit touching docs found; pass --since or --release"
        )
    return res.stdout.strip(), "auto"


def commit_summary(root, ref):
    res = run_git(["log", "-1", "--format=%h %s (%cd)", "--date=short", ref], root)
    return res.stdout.strip() if res.returncode == 0 else ref


def parse_name_status(output):
    """git diff --name-status -M lines -> list of (path, status)."""
    changes = []
    for line in output.splitlines():
        if not line.strip():
            continue
        parts = line.split("\t")
        status = parts[0][0]  # M, A, D, R100 -> R, ...
        if status == "R" and len(parts) >= 3:
            # rename: treat as removal of old path + addition of new path
            changes.append((parts[1], "D"))
            changes.append((parts[2], "A"))
        elif len(parts) >= 2:
            changes.append((parts[1], status))
    return changes


def collect_changes(root, baseline, head, worktree):
    res = run_git(["diff", "--name-status", "-M", f"{baseline}..{head}"], root)
    if res.returncode != 0:
        sys.exit(f"error: git diff failed: {res.stderr.strip()}")
    committed = dict(parse_name_status(res.stdout))

    if not worktree:
        return committed

    res = run_git(["diff", "--name-status", "-M", "HEAD"], root)
    if res.returncode == 0:
        for path, status in parse_name_status(res.stdout):
            prev = committed.get(path)
            if prev is None:
                committed[path] = status
            elif prev == "A" and status == "D":
                del committed[path]  # added then deleted: net zero
            elif prev == "A" and status == "M":
                pass  # still new relative to baseline
            else:
                committed[path] = status  # worktree state wins

    # untracked new files (not yet git-added) count as additions
    res = run_git(["ls-files", "--others", "--exclude-standard"], root)
    if res.returncode == 0:
        for path in res.stdout.splitlines():
            path = path.strip()
            if path and path not in committed:
                committed[path] = "A"
    return committed


def is_doc_path(path):
    return (
        path.startswith("docs/")
        or path.startswith("website/")
        or re.fullmatch(r"README[^/]*\.md", path) is not None
    )


def extract_entities(changes):
    """name -> {kind: set(statuses)} for documentable entities."""
    entities = {}

    def touch(name, kind, status):
        entities.setdefault(name, {"kind": kind, "statuses": set()})
        entities[name]["statuses"].add(status)

    patterns = [
        (re.compile(r"^src-tauri/bundled_skills/([^/]+)/"), "bundled_skill"),
        (re.compile(r"^src-tauri/src/mcp/builtin/([^/]+)/"), "builtin_server"),
        (re.compile(r"^src/features/([^/]+)/"), "feature"),
    ]
    for path, status in changes.items():
        for pat, kind in patterns:
            m = pat.match(path)
            if m:
                name = m.group(1)
                if kind == "builtin_server" and name in {"tests", "utils"}:
                    break  # shared helpers, not a documentable server
                touch(name, kind, status)
                break
    return entities


def entity_change_label(name, kind, statuses, root, baseline):
    """added = directory truly new at baseline; removed = all files deleted."""
    if statuses == {"D"}:
        return "removed"
    if statuses == {"A"}:
        res = run_git(
            ["ls-tree", "-d", "--name-only", baseline, ENTITY_DIRS[kind] + name], root
        )
        if res.returncode == 0 and not res.stdout.strip():
            return "added"
    return "modified"


def build_corpus(root):
    """Return (readmes, user_docs, other_docs) as list of (label, Path, text)."""
    readmes = []
    for f in sorted(root.glob("README*.md")):
        stem = f.stem  # "README" or "README.ko"
        lang = stem.split(".", 1)[1] if "." in stem else ""
        label = f"README.{lang}" if lang else "README"
        readmes.append((label, f, f.read_text(encoding="utf-8", errors="ignore")))

    user_docs, other_docs = [], []
    docs_dir = root / "docs"
    if docs_dir.exists():
        for f in sorted(docs_dir.rglob("*.md")):
            try:
                if f.stat().st_size > MAX_DOC_FILE_BYTES:
                    continue
                text = f.read_text(encoding="utf-8", errors="ignore")
            except OSError:
                continue
            rel = f.relative_to(root).as_posix()
            (user_docs if rel.startswith("docs/user/") else other_docs).append((rel, f, text))
    return readmes, user_docs, other_docs


def needles(name, kind=None):
    variants = {name, name.replace("_", "-"), name.replace("_", " ")}
    pats = [
        re.compile(r"(?<![\w-])" + re.escape(v) + r"(?![\w-])", re.IGNORECASE)
        for v in sorted(variants)
        if v
    ]
    if kind == "builtin_server":
        # also match tool ids like "agent__checkSession" (precise, avoids generic-word noise)
        pats.append(re.compile(r"(?<![\w-])" + re.escape(name) + r"__", re.IGNORECASE))
    return pats


def find_mentions(name, corpus, kind=None):
    pats = needles(name, kind)
    hits = []
    for label, _path, text in corpus:
        if any(p.search(text) for p in pats):
            hits.append(label)
    return hits


def digest_categories(changes):
    buckets = {
        "commands": lambda p: p.startswith("src-tauri/src/commands/"),
        "locales": lambda p: p.startswith("src/locales/"),
        "settings_ui": lambda p: "settings" in p and (
            p.startswith("src/features/") or p.startswith("src/components/")
        ),
        "agent_core": lambda p: p.startswith("src-tauri/src/agent/"),
        "http_server": lambda p: p.startswith("src-tauri/src/server/"),
        "frontend_lib": lambda p: p.startswith("src/lib/"),
    }
    digest = {name: [] for name in buckets}
    digest["other"] = []
    for path in changes:
        for name, pred in buckets.items():
            if pred(path):
                digest[name].append(path)
                break
        else:
            digest["other"].append(path)
    return {k: v for k, v in digest.items() if v}


def main():
    parser = argparse.ArgumentParser(
        description="Track code changes vs README/docs coverage and report gaps."
    )
    parser.add_argument("--since", help="baseline ref (commit, branch, tag)")
    parser.add_argument("--release", action="store_true", help="baseline = latest release tag")
    parser.add_argument("--head", default="HEAD", help="head ref (default: HEAD)")
    parser.add_argument(
        "--worktree", action="store_true",
        help="also include uncommitted and untracked changes",
    )
    parser.add_argument("--json", metavar="PATH", help="write JSON report to PATH")
    args = parser.parse_args()

    root = repo_root()
    baseline_ref, mode = resolve_baseline(root, args)
    baseline = run_git(["rev-parse", baseline_ref], root).stdout.strip()
    head = run_git(["rev-parse", args.head], root).stdout.strip()
    if baseline == head and not args.worktree:
        print("No changes since baseline.")
        return

    changes = collect_changes(root, baseline, args.head, args.worktree)
    doc_changes = {p: s for p, s in changes.items() if is_doc_path(p)}
    code_changes = {p: s for p, s in changes.items() if not is_doc_path(p)}

    entities = extract_entities(code_changes)
    readmes, user_docs, other_docs = build_corpus(root)
    user_corpus = readmes + user_docs

    entity_reports, actions = [], []
    for name in sorted(entities):
        info = entities[name]
        kind = info["kind"]
        change = entity_change_label(name, kind, info["statuses"], root, baseline)
        mentions = find_mentions(name, user_corpus, kind)
        user_files = [m for m in mentions if not m.startswith("docs/") or m.startswith("docs/user/")]
        other_hits = find_mentions(name, other_docs, kind)

        if change == "removed":
            coverage = "STALE" if user_files else ("INTERNAL_ONLY" if other_hits else "GONE")
        elif user_files:
            coverage = "USER_COVERED"
        elif other_hits:
            coverage = "INTERNAL_ONLY"
        else:
            coverage = "MISSING"

        base_text = next((t for l, _p, t in readmes if l == "README"), None)
        base_mentioned = base_text is not None and any(p.search(base_text) for p in needles(name, kind))
        readme_langs_missing = []
        if base_mentioned and kind in ("bundled_skill", "feature"):
            for lang in README_LANGS:
                entry = next((t for l, _p, t in readmes if l == f"README.{lang}"), None)
                if entry is None or not any(p.search(entry) for p in needles(name, kind)):
                    readme_langs_missing.append(lang)

        entity_reports.append({
            "name": name,
            "kind": kind,
            "change": change,
            "coverage": coverage,
            "mentioned_in_user_docs": user_files[:5],
            "mentioned_in_other_docs": other_hits[:5],
            "readme_langs_missing": readme_langs_missing,
        })

        targets = KIND_TARGETS.get(kind, [])
        if change == "added" and coverage in ("MISSING", "INTERNAL_ONLY"):
            prio = "P0" if coverage == "MISSING" else "P1"
            actions.append({"priority": prio, "entity": name, "kind": kind,
                            "action": f"document new {kind} '{name}'", "target_docs": targets})
        elif change == "removed" and coverage == "STALE":
            actions.append({"priority": "P1", "entity": name, "kind": kind,
                            "action": f"remove stale references to deleted {kind} '{name}'",
                            "target_docs": user_files})
        elif change == "added" and coverage == "USER_COVERED" and readme_langs_missing:
            actions.append({"priority": "P2", "entity": name, "kind": kind,
                            "action": f"sync localized READMEs for '{name}'",
                            "target_docs": [f"README.{l}.md" for l in readme_langs_missing]})
        elif change == "modified" and coverage in ("USER_COVERED", "INTERNAL_ONLY", "MISSING"):
            actions.append({"priority": "P2", "entity": name, "kind": kind,
                            "action": f"review docs for modified {kind} '{name}'",
                            "target_docs": targets})

    digest = digest_categories(code_changes)
    result = {
        "baseline": {"ref": baseline_ref, "hash": baseline[:12],
                     "summary": commit_summary(root, baseline_ref), "mode": mode},
        "head": head[:12],
        "worktree_included": args.worktree,
        "counts": {"code_files": len(code_changes), "doc_files": len(doc_changes)},
        "entities": entity_reports,
        "actions": actions,
        "digest": {k: {"count": len(v), "samples": v[:5]} for k, v in digest.items()},
    }

    print(render_markdown(result))
    if args.json:
        out = Path(args.json)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(result, indent=2, ensure_ascii=False), encoding="utf-8")
        print(f"\nJSON report: {out}", file=sys.stderr)


def render_markdown(r):
    b = r["baseline"]
    lines = [
        "# Docs Sync - Change vs Documentation Gap Report",
        "",
        f"- Baseline: `{b['hash']}` ({b['summary']}) [{b['mode']}]",
        f"- Head: `{r['head']}`",
        f"- Worktree included: {r['worktree_included']}",
        f"- Changed files: {r['counts']['code_files']} code, {r['counts']['doc_files']} docs",
        "",
    ]
    ents = r["entities"]
    if not ents:
        lines.append("No documentable entities (skills / builtin servers / features) changed.")
    else:
        lines += [
            "## Entity Coverage",
            "",
            "| Entity | Kind | Change | Coverage | Mentioned In | README langs missing |",
            "| --- | --- | --- | --- | --- | --- |",
        ]
        icon = {"MISSING": "🔴", "STALE": "🟠", "INTERNAL_ONLY": "🟡",
                "USER_COVERED": "✅", "GONE": "⚪"}
        for e in ents:
            mentioned = ", ".join(f"`{m}`" for m in (e["mentioned_in_user_docs"] or e["mentioned_in_other_docs"])[:3]) or "-"
            langs = ", ".join(e["readme_langs_missing"]) or "-"
            lines.append(
                f"| `{e['name']}` | {e['kind']} | {e['change']} | "
                f"{icon.get(e['coverage'], '')} {e['coverage']} | {mentioned} | {langs} |"
            )
        lines.append("")

    if r["actions"]:
        lines += ["## Actionable Gaps", ""]
        for a in r["actions"]:
            targets = "; ".join(f"`{t}`" for t in a["target_docs"][:4])
            lines.append(f"- **[{a['priority']}]** {a['action']} → {targets}")
        lines.append("")
    else:
        lines += ["✅ No actionable doc gaps detected.", ""]

    lines += ["## Change Digest (code)", ""]
    for k, v in r["digest"].items():
        samples = ", ".join(f"`{s}`" for s in v["samples"])
        more = f" (+{v['count'] - len(v['samples'])} more)" if v["count"] > len(v["samples"]) else ""
        lines.append(f"- **{k}**: {v['count']} file(s) - {samples}{more}")
    lines.append("")
    return "\n".join(lines)


if __name__ == "__main__":
    main()