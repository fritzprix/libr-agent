//! Compact error recovery integration tests, split by responsibility (#3437).
//!
//! The former single `compact_error_recovery_tests.rs` (1070 lines) crossed the
//! 1000-line red threshold of `scripts/find_large_files.sh`. The directory keeps
//! the public module path `compact_error_recovery_tests` stable for
//! `integration/mod.rs` and groups the tests as:
//!
//! - `harness` — shared recording dispatcher, session builders, and asserts
//! - `preflight_failures` — preflight / blocking compact failure paths
//! - `manual_compact_failures` — manual compact failure paths
//! - `budget_retry_classification` — pure budget-retry classification matrix
//! - `compact_state_events` — compact-state event JSON / recovering ladder

mod budget_retry_classification;
mod compact_state_events;
mod harness;
mod manual_compact_failures;
mod preflight_failures;
