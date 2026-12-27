//! workspace shell integration suite (issue #3807).
//!
//! Formerly separate root-level `tests/<name>.rs` crates, grouped so CI links one
//! binary per group instead of one per file. Every member stays an individual
//! file under `tests/workspace_shell_tests/`; this root-level entrypoint is what
//! `scripts/run-rust-tests-sequential.cjs` (listIntegrationTestTargets) discovers.
//! Windows-safe members only — the gui-gated `e2e_*` targets and the
//! `#![cfg(not(windows))]` `integration_tests` monolith stay separate.

#[path = "workspace_shell_tests/async_shell_exec_tests.rs"]
mod async_shell_exec_tests;

#[path = "workspace_shell_tests/container_attach_fs_tests.rs"]
mod container_attach_fs_tests;

#[path = "workspace_shell_tests/text_encoding_tests.rs"]
mod text_encoding_tests;

#[path = "workspace_shell_tests/windows_path_env_recovery_tests.rs"]
mod windows_path_env_recovery_tests;

#[path = "workspace_shell_tests/windows_path_validation_tests.rs"]
mod windows_path_validation_tests;

#[path = "workspace_shell_tests/windows_stdin_encoding_tests.rs"]
mod windows_stdin_encoding_tests;

#[path = "workspace_shell_tests/workspace_execution_platform_tests.rs"]
mod workspace_execution_platform_tests;

#[path = "workspace_shell_tests/workspace_running_processes_context_tests.rs"]
mod workspace_running_processes_context_tests;

#[path = "workspace_shell_tests/workspace_shell_empty_io_tests.rs"]
mod workspace_shell_empty_io_tests;

#[path = "workspace_shell_tests/workspace_shell_tool_profile_tests.rs"]
mod workspace_shell_tool_profile_tests;

#[path = "workspace_shell_tests/workspace_shell_waiting_prompt_tests.rs"]
mod workspace_shell_waiting_prompt_tests;
