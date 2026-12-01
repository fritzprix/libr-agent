# Local checks

Run from `$WT`, through `LR`. Run the tests that cover your change. CI runs the full suite.

- Rust: `pnpm rust:test --lib <filter>` or `pnpm rust:test --test <name>`, `pnpm rust:fmt:check`. Add `pnpm rust:clippy` for wide changes. Never run raw `cargo`.
- TypeScript: `pnpm vitest run <path>`, `pnpm lint`, `pnpm tsc --noEmit` when types change. Never run bare `pnpm test`.
- Locale files: `pnpm i18n:audit`. Skills: `pnpm skills:audit`, `pnpm skills:mirror:check`. Docs: `pnpm prettier --check <files>`.
- Run `pnpm install --frozen-lockfile` in `$WT` when `pnpm-lock.yaml` changed.

In the PR test plan, list what you ran and what you left to CI.
