# AI Service Helpers

Shared TypeScript helpers for LLM provider configuration, model discovery, and
stream UI types. Chat completion and tool streaming run in the Rust LLM
executor; this package no longer hosts provider SDK clients.

## What lives here

- **Types**: `AIServiceProvider`, `TokenUsage`, `AIServiceConfig`, stream event
  shapes used by the Rust stream listener UI
- **Custom providers**: OpenAI-compatible endpoint ids (`custom:<id>`), runtime
  config resolution, settings migration
- **Model list / cache**: dynamic `list_llm_models` wiring, SWR key fingerprints,
  local model cache, capability lookups
- **UI helpers**: thinking-effort mapping, reasoning-budget caps, token metrics
  helpers, last-selected model storage

## Related modules

- Rust LLM client / executor: `src-tauri` agent LLM path
- Settings service: provider API keys and custom endpoint records
