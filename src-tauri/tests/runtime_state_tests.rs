//! runtime state integration suite (issue #3807).
//!
//! Formerly separate root-level `tests/<name>.rs` crates, grouped so CI links one
//! binary per group instead of one per file. Every member stays an individual
//! file under `tests/runtime_state_tests/`; this root-level entrypoint is what
//! `scripts/run-rust-tests-sequential.cjs` (listIntegrationTestTargets) discovers.
//! Windows-safe members only — the gui-gated `e2e_*` targets and the
//! `#![cfg(not(windows))]` `integration_tests` monolith stay separate.

#[path = "runtime_state_tests/compaction_intent_ledger_tests.rs"]
mod compaction_intent_ledger_tests;

#[path = "runtime_state_tests/complexity_model_routing_tests.rs"]
mod complexity_model_routing_tests;

#[path = "runtime_state_tests/execution_mode_ssot_tests.rs"]
mod execution_mode_ssot_tests;

#[path = "runtime_state_tests/reasoning_budget_recovery_tests.rs"]
mod reasoning_budget_recovery_tests;

#[path = "runtime_state_tests/request_layout_checkpoint_tests.rs"]
mod request_layout_checkpoint_tests;

#[path = "runtime_state_tests/request_layout_epoch_perf_tests.rs"]
mod request_layout_epoch_perf_tests;

#[path = "runtime_state_tests/runtime_state_reuse_promote_tests.rs"]
mod runtime_state_reuse_promote_tests;

#[path = "runtime_state_tests/runtime_state_summary_tests.rs"]
mod runtime_state_summary_tests;

#[path = "runtime_state_tests/scheduled_task_run_claim_tests.rs"]
mod scheduled_task_run_claim_tests;

#[path = "runtime_state_tests/startup_phase_timing_tests.rs"]
mod startup_phase_timing_tests;
