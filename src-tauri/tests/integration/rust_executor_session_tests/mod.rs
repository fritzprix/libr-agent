//! The Rust LLM executor (#2704, #3094) answering requests against a
//! loopback OpenAI-compatible server.
//!
//! `configure` pins the endpoint and the delivery target for each test, so
//! nothing reads or sets the process environment.
//!
//! Limit: the session handlers (`handle_llm_response`, tool execution,
//! settlement) clone the app handle, and a mock-runtime handle reinterpreted as
//! the `Wry` one cannot be cloned (it crashes). So results are delivered to a
//! recording sink here, and the session loop itself is covered by its own tests.
//!
//! Split by responsibility (#3440): `harness` (shared mocks, builders, sink,
//! guards), `turns_and_compaction`, `fallback_routing`, `resampling`,
//! `gemini_malformed_call`, `media_fallback`. The re-exports below keep the
//! original public surface for sibling test files that import from
//! `crate::integration::rust_executor_session_tests::…`
//! (`rust_executor_media_hydration_tests`, `rust_executor_compaction_reasoning_tests`).

mod fallback_routing;
mod gemini_malformed_call;
mod harness;
mod media_fallback;
mod resampling;
mod turns_and_compaction;

pub use harness::{
    compact_request, config, deliver_to, install_settings, message, mock_provider, request,
    text_of, text_reply, tool_call_reply, wait_for, RecordingSink, PROVIDER, TEST_GUARD,
};
pub use media_fallback::{body_has_media, fail_body_then_sse};
