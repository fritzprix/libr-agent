//! server data integration suite (issue #3807).
//!
//! Formerly separate root-level `tests/<name>.rs` crates, grouped so CI links one
//! binary per group instead of one per file. Every member stays an individual
//! file under `tests/server_data_tests/`; this root-level entrypoint is what
//! `scripts/run-rust-tests-sequential.cjs` (listIntegrationTestTargets) discovers.
//! Windows-safe members only — the gui-gated `e2e_*` targets and the
//! `#![cfg(not(windows))]` `integration_tests` monolith stay separate.

#[path = "server_data_tests/assistant_message_shape_tests.rs"]
mod assistant_message_shape_tests;

#[path = "server_data_tests/http_access_guard_tests.rs"]
mod http_access_guard_tests;

#[path = "server_data_tests/markdown_pdf_export_tests.rs"]
mod markdown_pdf_export_tests;

#[path = "server_data_tests/message_cursor_pagination_tests.rs"]
mod message_cursor_pagination_tests;

#[path = "server_data_tests/message_merge_tests.rs"]
mod message_merge_tests;

#[path = "server_data_tests/persistence_query_tests.rs"]
mod persistence_query_tests;

#[path = "server_data_tests/powershell_stderr_sanitize_tests.rs"]
mod powershell_stderr_sanitize_tests;

#[path = "server_data_tests/shared_backend_client_tests.rs"]
mod shared_backend_client_tests;
