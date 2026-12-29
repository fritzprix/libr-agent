//! Windows-safe coverage for LLM request layout / session-context injection.
//! (Standalone binary — does not pull AppHandle/WebView into the link.)
//!
//! Since #3384 the volatile session context is sent epoch-frozen: one full
//! `<session-context>` block per epoch, then only changed-section delta
//! blocks, all re-inserted byte-identically so the provider prompt cache
//! keeps hitting.
//!
//! Split into focused scenario modules (#3680):
//!
//! - [`fixtures`] — message builders and #3384 epoch section/block helpers.
//! - [`placement`] — synthetic-context insertion index, tail placement, and
//!   the #3866 unified layout for formerly non-synthetic providers.
//! - [`epoch`] — epoch-frozen full/delta blocks and epoch invalidation.

// Integration-test crate roots resolve bare `mod x;` against `tests/`, so the
// scenario modules need explicit paths (same convention as
// `circuit_breaker_batch_loop_tests.rs`).
#[path = "request_layout_checkpoint_tests/epoch.rs"]
mod epoch;
#[path = "request_layout_checkpoint_tests/fixtures.rs"]
mod fixtures;
#[path = "request_layout_checkpoint_tests/placement.rs"]
mod placement;
