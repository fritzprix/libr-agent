//! Windows-safe integration coverage for tool-loop resample policy, split
//! into focused scenario modules (#3679):
//!
//! - [`fixtures`] — shared message/session builders, the preprocess driver,
//!   and the cross-test settings guard.
//! - [`resample_triggers`] — repeated error/success/batch outcomes and
//!   duplicate-in-batch suppression.
//! - [`resample_budget`] — budget exhaustion and history-count blocking.
//! - [`settings_mutation_tests`] — experimental settings mutations
//!   (non-Windows only; see that module's doc).

// Integration-test crate roots resolve bare `mod x;` against `tests/`, so the
// scenario modules need explicit paths (same convention as
// `circuit_breaker_batch_loop_tests.rs`).
#[path = "tool_loop_resample_tests/fixtures.rs"]
mod fixtures;
#[path = "tool_loop_resample_tests/resample_budget.rs"]
mod resample_budget;
#[path = "tool_loop_resample_tests/resample_triggers.rs"]
mod resample_triggers;
#[cfg(not(windows))]
#[path = "tool_loop_resample_tests/settings_mutation_tests.rs"]
mod settings_mutation_tests;
