# LibrAgent

LibrAgent is a local desktop AI agent app: React + TypeScript frontend, Rust + Tauri 2 backend, SQLite storage, MCP tools.

## Principles

- Read the code before you state a fact or make a change. Do not guess.
- Cite evidence as `file:line`.
- KISS: this is a local single-user app. Do not add distributed-system layers, wrappers, or a second ID or state for the same thing.
- DRY: one source of truth for each rule, value, and decision.
- YAGNI: build only what the task needs now.
- Minimal change: touch only the files the task needs.

## Structure

| Path                        | Role                                                                                                                                  |
| --------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| `src/`                      | Frontend. `features/` per feature, `components/` shared UI, `lib/` services and Tauri wrappers, `locales/` i18n                       |
| `src-tauri/src/`            | Backend. `agent/` orchestration, `mcp/` builtin and external MCP, `commands/` Tauri commands, `entity/` SeaORM, `server/` HTTP server |
| `src-tauri/tests/`          | Rust integration tests                                                                                                                |
| `src-tauri/bundled_skills/` | Skills shipped with the app                                                                                                           |
| `docs/`                     | `architecture/`, `guides/`, `api/` for developers; `user/` is the public site for non-developers (no internals)                       |
| `.agents/skills/`           | Dev skills, including the worker and gatekeeper loops                                                                                 |
| `scripts/`                  | Build, test, and audit scripts                                                                                                        |
| `chrome-extension/`         | Browser extension                                                                                                                     |
| `.github/workflows/`        | CI                                                                                                                                    |

## Build and test

Use `pnpm` scripts from `package.json`; for Rust use only the `pnpm rust:*` wrappers, never raw `cargo` (it links many large test binaries at once and runs out of memory). Which checks to run: `.agents/skills/worker-loop/references/verification.md`.
