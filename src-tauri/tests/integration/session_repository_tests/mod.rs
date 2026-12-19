//! Session repository integration tests.
//!
//! Covers SqliteSessionRepository against a migrated SQLite database: row
//! CRUD, status/metadata updates, listing and ordering queries, session
//! column extensions (last_error, preflight token metrics), and the
//! tool-config override (#3517).
//!
//! The 817-line monolith was split into focused parts (#3688); the module
//! path `session_repository_tests` stays stable for `integration/mod.rs`.
//! Boundaries:
//! - `harness` — shared imports and fixtures (setup_repo, build_session,
//!   sessions_column_count).
//! - `session_crud` — create/read/upsert/delete of session rows.
//! - `session_metadata_updates` — status, status reason, bookmark, rename,
//!   and SessionStatus serialization.
//! - `session_listing` — list/order queries (all sessions, ids, org) and
//!   legacy-row column reads.
//! - `column_extensions` — last_error (#3399) and preflight token metric
//!   columns: round trips, guards, and the migration.
//! - `tool_override` — the tool-config override column (#3517): round
//!   trips, per-field replacement, and the migration.
//!
//! Parts reach the shared fixtures via `use super::harness::*;`, matching
//! the sibling directory-module pattern.

mod column_extensions;
mod harness;
mod session_crud;
mod session_listing;
mod session_metadata_updates;
mod tool_override;
