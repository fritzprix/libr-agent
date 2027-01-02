//! agent session integration suite (issue #3807).
//!
//! Formerly separate root-level `tests/<name>.rs` crates, grouped so CI links one
//! binary per group instead of one per file. Every member stays an individual
//! file under `tests/agent_session_tests/`; this root-level entrypoint is what
//! `scripts/run-rust-tests-sequential.cjs` (listIntegrationTestTargets) discovers.
//! Windows-safe members only — the gui-gated `e2e_*` targets and the
//! `#![cfg(not(windows))]` `integration_tests` monolith stay separate.

#[path = "agent_session_tests/agent_cancelled_wait_tests.rs"]
mod agent_cancelled_wait_tests;

#[path = "agent_session_tests/agent_org_service_context_tests.rs"]
mod agent_org_service_context_tests;

#[path = "agent_session_tests/check_session_enrichment_tests.rs"]
mod check_session_enrichment_tests;

#[path = "agent_session_tests/check_session_wait_timeout_tests.rs"]
mod check_session_wait_timeout_tests;

#[path = "agent_session_tests/create_agent_tool_guidance_tests.rs"]
mod create_agent_tool_guidance_tests;

#[path = "agent_session_tests/create_session_request_tests.rs"]
mod create_session_request_tests;

#[path = "agent_session_tests/session_creation_lifecycle_tests.rs"]
mod session_creation_lifecycle_tests;

#[path = "agent_session_tests/session_export_atif_tests.rs"]
mod session_export_atif_tests;

#[path = "agent_session_tests/session_id_display_tests.rs"]
mod session_id_display_tests;

#[path = "agent_session_tests/session_start_mcp_regression_tests.rs"]
mod session_start_mcp_regression_tests;

#[path = "agent_session_tests/spawn_workspace_inherit_tests.rs"]
mod spawn_workspace_inherit_tests;

#[path = "agent_session_tests/teamwork_org_lineage_stamp_tests.rs"]
mod teamwork_org_lineage_stamp_tests;

#[path = "agent_session_tests/verify_session_access_report_tests.rs"]
mod verify_session_access_report_tests;
