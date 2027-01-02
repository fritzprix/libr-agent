//! browser skills cli integration suite (issue #3807).
//!
//! Formerly separate root-level `tests/<name>.rs` crates, grouped so CI links one
//! binary per group instead of one per file. Every member stays an individual
//! file under `tests/browser_skills_cli_tests/`; this root-level entrypoint is what
//! `scripts/run-rust-tests-sequential.cjs` (listIntegrationTestTargets) discovers.
//! Windows-safe members only — the gui-gated `e2e_*` targets and the
//! `#![cfg(not(windows))]` `integration_tests` monolith stay separate.

#[path = "browser_skills_cli_tests/browser_extension_bridge_message_tests.rs"]
mod browser_extension_bridge_message_tests;

#[path = "browser_skills_cli_tests/browser_screenshot_limit_tests.rs"]
mod browser_screenshot_limit_tests;

#[path = "browser_skills_cli_tests/bundled_skill_permission_tests.rs"]
mod bundled_skill_permission_tests;

#[path = "browser_skills_cli_tests/bundled_skill_timeout_tests.rs"]
mod bundled_skill_timeout_tests;

#[path = "browser_skills_cli_tests/libragent_cli_headless_tests.rs"]
mod libragent_cli_headless_tests;
