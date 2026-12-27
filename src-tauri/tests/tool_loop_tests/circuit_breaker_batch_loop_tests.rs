//! Windows-safe circuit-breaker batch-loop coverage (including outcome-aware
//! batch streaks).
//!
//! The consolidated `integration_tests` binary is `#![cfg(not(windows))]` because
//! it links the full Tauri/WebView path. These cases stay runnable on Windows.

#[path = "../common/circuit_breaker_fixtures.rs"]
mod circuit_breaker_fixtures;

// The 1319-line monolith was split into focused parts (#3444). The fixtures
// module stays declared here so parts reach it as super::circuit_breaker_fixtures.

#[path = "circuit_breaker_batch_loop_tests/fast_wait_caps.rs"]
mod fast_wait_caps;
#[path = "circuit_breaker_batch_loop_tests/harness.rs"]
mod harness;
#[path = "circuit_breaker_batch_loop_tests/mixed_intra_batch.rs"]
mod mixed_intra_batch;
#[path = "circuit_breaker_batch_loop_tests/wait_batches.rs"]
mod wait_batches;
