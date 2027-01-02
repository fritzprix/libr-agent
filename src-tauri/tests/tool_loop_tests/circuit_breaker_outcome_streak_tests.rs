//! Windows-safe coverage for outcome-aware per-tool circuit-breaker streaks.
//!
//! Canonical home for these cases. Do not duplicate them under
//! `tests/integration/circuit_breaker_recovery_tests.rs` (that binary is
//! `#![cfg(not(windows))]` and only covers recovery/escalation paths).

#[allow(dead_code)]
#[path = "../common/circuit_breaker_fixtures.rs"]
mod circuit_breaker_fixtures;

// The 1332-line monolith was split into focused parts (#3444). The fixtures
// module stays declared here so parts reach it as super::circuit_breaker_fixtures.

#[path = "circuit_breaker_outcome_streak_tests/fast_wait_caps.rs"]
mod fast_wait_caps;
#[path = "circuit_breaker_outcome_streak_tests/harness.rs"]
mod harness;
#[path = "circuit_breaker_outcome_streak_tests/outcome_basics.rs"]
mod outcome_basics;
#[path = "circuit_breaker_outcome_streak_tests/soft_blocks_and_shell.rs"]
mod soft_blocks_and_shell;
#[path = "circuit_breaker_outcome_streak_tests/wait_streaks.rs"]
mod wait_streaks;
