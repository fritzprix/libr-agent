---
name: docs-sync
description: >
  Close the documentation loop: track code changes since the last docs update, find
  README / docs coverage gaps (new, removed, or changed bundled skills, builtin MCP
  servers, and frontend features), then apply the updates with KO/EN and multi-language
  README parity. Use when the user asks to sync docs with code, check which doc/README
  updates are missing after recent changes, or update docs and README for a release
  window. Triggers on: "doc 업데이트 누락 분석", "문서 업데이트 누락 확인", "코드 변경사항 문서 반영",
  "README 최신화", "docs 업데이트 빠져있는지 확인하고 업데이트", "sync docs with code",
  "update docs for recent changes", "doc gap check and fix", "docs-sync".
---

# Docs Sync

Track code changes → find README/docs coverage gaps → apply updates. One closed loop.
For parity/style-only audits without updates, use the `audit-docs` skill instead.

## Workflow

### Step 1 — Track changes and detect gaps

```bash
# Auto baseline: last commit touching README*.md / docs/ / website/
python3 .agents/skills/docs-sync/scripts/track_doc_gaps.py

# Baseline options
python3 .agents/skills/docs-sync/scripts/track_doc_gaps.py --release       # since latest tag
python3 .agents/skills/docs-sync/scripts/track_doc_gaps.py --since v0.9.0  # explicit ref
python3 .agents/skills/docs-sync/scripts/track_doc_gaps.py --worktree      # + uncommitted & untracked files
python3 .agents/skills/docs-sync/scripts/track_doc_gaps.py --json .libragent/tmp/doc-gaps.json
```

Read the report. Key fields per entity: `Change` (added / removed / modified),
`Coverage` (USER_COVERED ✅ / INTERNAL_ONLY 🟡 / MISSING 🔴 / STALE 🟠), and
`README langs missing`. The `Actionable Gaps` list ranks work P0 → P2 with target docs.

### Step 2 — Verify against real code before writing

The report is a map, not ground truth. For every gap you plan to fix:

1. Read the changed source (`git diff <baseline>..HEAD -- <path>`, or the files) to learn
   what actually changed and what users will see.
2. Read the target doc section to learn what it currently claims.
3. Never document anything you have not verified in code. Note evidence as `file:line`.

### Step 3 — Apply updates

Entity kind → target docs:

| Kind            | User docs targets                                        | Notes                                                        |
| --------------- | -------------------------------------------------------- | ------------------------------------------------------------ |
| `bundled_skill` | `docs/user/guides/skills.md` (+ `docs/user/en/` mirror)  | add to the skills catalog; README only when flagship          |
| `builtin_server`| `docs/user/guides/builtin-tools.md` (+ EN mirror)        | tool ids look like `server__tool`; dev doc: `src-tauri/src/mcp/builtin/README.md` |
| `feature`       | matching `docs/user/guides/*.md`, `docs/architecture/`   | pick by feature area; internal spec → `docs/architecture/`    |

Editing rules:

- Minimal diff: extend existing sections and tables; do not restructure docs.
- DRY: link to the canonical doc instead of copying content.
- `docs/user/` is the public site: no internals, no code identifiers in layman text
  (wording rules: `i18n-language-standards` skill).
- KO↔EN parity: every edit under `docs/user/**` needs the matching `docs/user/en/**` file.
- README ships in 8 languages (`README.md` + de/es/fr/ja/ko/pt/zh). Update all of them
  when a flagship feature changes; otherwise leave localized READMEs untouched.
- STALE gaps: delete references to removed entities from user docs and indexes.
- Do not touch `CHANGELOG.md` unless asked. Do not commit unless asked.

Scope gate: if the plan touches more than ~7 files or deletes existing doc sections,
show the plan and get confirmation first; otherwise proceed directly.

### Step 4 — Verify and report

1. Re-run the tracker; fixed gaps should disappear or downgrade in priority.
2. Format check on touched files only:
   `npx prettier --check <files>` (repair with `npx prettier --write <files>`).
3. Report a summary table: entity | action taken | files changed | coverage now.

## Boundaries

- Analysis only, no updates → `audit-docs` skill.
- Heavy builds (vitepress, `pnpm build`) only on explicit request; markdown edits do
  not need them.
- Source code is read-only here; this skill only writes docs.