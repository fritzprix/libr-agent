//! Compaction reasoning-effort tests for #3314 and #3381: the
//! `preserveReasoningDuringCompaction` Advanced setting decides whether the
//! compaction turn keeps the configured `reasoning_effort` or omits it. It
//! defaults to on (#3381) so the provider's prompt-cache prefix stays valid
//! across compaction; turning it off restores the #2760 behavior of
//! omitting the effort to save summary tokens.
//!
//! Kept in its own file so `rust_executor_session_tests.rs` stays within the
//! changed-file size limit; the loopback-provider and delivery helpers are
//! shared from `rust_executor_session_tests` so both files drive the same
//! mock executor path.

use std::sync::Arc;

use serde_json::json;
use tauri_mcp_agent_lib::agent::llm::rust_executor::{configure, dispatch_compaction};
use tauri_mcp_agent_lib::agent::llm::types::{CompactRequest, CompactionParentRequest};

use crate::integration::rust_executor_session_tests::{
    config, deliver_to, install_settings, message, mock_provider, text_reply, wait_for,
    RecordingSink, PROVIDER, TEST_GUARD,
};

/// A minimal compaction request for the mock provider. Mirrors the private
/// helper in `rust_executor_session_tests` so that file needs no change
/// beyond the shared `RecordingSink::compactions` recorder.
fn compaction_request(session_id: &str) -> CompactRequest {
    CompactRequest {
        session_id: session_id.to_string(),
        session_name: "test session".to_string(),
        messages: vec![
            message(session_id, "u1", "user", "hello", 1_000),
            message(session_id, "a1", "assistant", "hi", 2_000),
        ],
        to_id: "compact-1".to_string(),
        compacted_delta_count: 2,
        parent_request: Some(CompactionParentRequest {
            model: "mock-model".to_string(),
            provider: PROVIDER.to_string(),
            system_prompt: Some("rust executor test".to_string()),
            session_context: None,
            available_tools: None,
        }),
        resume_completion_after_compact: false,
    }
}

/// #3381: compaction keeps the thinking budget by default, so the provider
/// sees the configured `reasoning_effort` on the compaction turn and its
/// prompt-cache prefix stays valid across compaction.
#[tokio::test]
async fn a_compaction_preserves_reasoning_effort_by_default() {
    let _guard = TEST_GUARD.lock().await;
    let _settings =
        install_settings(&[("advancedSettings", json!({ "thinkingEffort": "medium" }))]).await;
    let session_id = "rust-executor-compaction-reasoning-default";
    let provider = mock_provider(vec![text_reply("A tidy summary.")]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));

    dispatch_compaction(&compaction_request(session_id), deliver_to(&sink))
        .await
        .unwrap();
    wait_for("the compaction summary", || {
        !sink.compactions.lock().unwrap().is_empty()
    })
    .await;

    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["reasoning_effort"], json!("medium"));
}

/// #3381: turning the setting off restores the #2760 behavior — the
/// compaction turn omits `reasoning_effort` to save summary tokens.
#[tokio::test]
async fn a_compaction_omits_reasoning_effort_when_opted_out() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[(
        "advancedSettings",
        json!({
            "thinkingEffort": "medium",
            "preserveReasoningDuringCompaction": false,
        }),
    )])
    .await;
    let session_id = "rust-executor-compaction-reasoning-opted-out";
    let provider = mock_provider(vec![text_reply("A tidy summary.")]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));

    dispatch_compaction(&compaction_request(session_id), deliver_to(&sink))
        .await
        .unwrap();
    wait_for("the compaction summary", || {
        !sink.compactions.lock().unwrap().is_empty()
    })
    .await;

    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].get("reasoning_effort").is_none(),
        "compaction must omit reasoning_effort when opted out: {:#}",
        requests[0]
    );
}

/// #3314: with the opt-in setting on, the compaction turn keeps the
/// configured `reasoning_effort`, so the provider's prompt-cache prefix
/// stays valid across compaction.
#[tokio::test]
async fn a_compaction_preserves_reasoning_effort_when_opted_in() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[(
        "advancedSettings",
        json!({
            "thinkingEffort": "medium",
            "preserveReasoningDuringCompaction": true,
        }),
    )])
    .await;
    let session_id = "rust-executor-compaction-reasoning-preserved";
    let provider = mock_provider(vec![text_reply("A tidy summary.")]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));

    dispatch_compaction(&compaction_request(session_id), deliver_to(&sink))
        .await
        .unwrap();
    wait_for("the compaction summary", || {
        !sink.compactions.lock().unwrap().is_empty()
    })
    .await;

    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["reasoning_effort"], json!("medium"));
}
