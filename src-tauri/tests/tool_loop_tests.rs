//! tool loop integration suite (issue #3807).
//!
//! Formerly separate root-level `tests/<name>.rs` crates, grouped so CI links one
//! binary per group instead of one per file. Every member stays an individual
//! file under `tests/tool_loop_tests/`; this root-level entrypoint is what
//! `scripts/run-rust-tests-sequential.cjs` (listIntegrationTestTargets) discovers.
//! Windows-safe members only — the gui-gated `e2e_*` targets and the
//! `#![cfg(not(windows))]` `integration_tests` monolith stay separate.

#[path = "tool_loop_tests/circuit_breaker_batch_loop_tests.rs"]
mod circuit_breaker_batch_loop_tests;

#[path = "tool_loop_tests/circuit_breaker_outcome_streak_tests.rs"]
mod circuit_breaker_outcome_streak_tests;

#[path = "tool_loop_tests/invalid_tool_args_resample_tests.rs"]
mod invalid_tool_args_resample_tests;

#[path = "tool_loop_tests/mcp_stdio_stderr_pipe_regression.rs"]
mod mcp_stdio_stderr_pipe_regression;

#[path = "tool_loop_tests/readonly_tool_hint_tests.rs"]
mod readonly_tool_hint_tests;

#[path = "tool_loop_tests/tool_loop_resample_tests.rs"]
mod tool_loop_resample_tests;

#[path = "tool_loop_tests/truncated_tool_args_tests.rs"]
mod truncated_tool_args_tests;

#[path = "tool_loop_tests/wait_extension_schema_tests.rs"]
mod wait_extension_schema_tests;
