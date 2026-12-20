//! Integration tests for the builtin history server.
//!
//! The 903-line monolith was split into focused parts (#3681); the module
//! path `history_builtin_tests` stays stable for `integration/mod.rs`.
//!
//! - `harness` — shared imports, test DB, and the seeded history fixture.
//! - `tool_schemas` — tool schema regression tests (no DB).
//! - `history_list` — `listSessions` filtering and ordering.
//! - `history_read` — `readSession` / `readMessage` behaviour.
//! - `history_search` — `searchMessages` behaviour.

mod harness;
mod history_list;
mod history_read;
mod history_search;
mod tool_schemas;
