# Local checks

Run from `$WT`, through `LR`. Before `worker:done`, run the deterministic preflight:

```bash
LR pnpm worker:preflight
# optional: LR pnpm worker:preflight -- --base origin/<base>
# optional: LR pnpm worker:preflight -- --dry-run
```

`scripts/worker-preflight.mjs` first rejects merge commits (`git rev-list --merges <base>..HEAD`) and warns on uncommitted tracked changes, then inspects `git diff --name-only <base>...HEAD` and runs only matching checks (TS lint/tsc/prettier, docs prettier, i18n, bundled skills, `pnpm rust:*`, four loop suites). Never invoke raw `cargo`.

Also run the tests that cover your change when preflight's filters are too broad or too narrow. CI still runs the full suite.

- Rust: `pnpm rust:test --lib <filter>` or `pnpm rust:test --test <name>`, `pnpm rust:fmt:check`. Add `pnpm rust:clippy` for wide changes. Never run raw `cargo`.
- TypeScript: `pnpm vitest run <path>`, `pnpm lint`, `pnpm tsc --noEmit` when types change. Never run bare `pnpm test`.
- Locale files: `pnpm i18n:audit`. Skills: `pnpm skills:audit`, `pnpm skills:mirror:check`. Docs: `pnpm prettier --check <files>`.
- Run `pnpm install --frozen-lockfile` in `$WT` when `pnpm-lock.yaml` changed.

In the PR test plan, list what you ran and what you left to CI.
