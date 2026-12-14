//! Regression tests for #3316: tool-produced media externalized to workspace
//! `file://` URIs (`data: None`) must be hydrated back to base64 before the
//! outbound multimodal request is built, and a non-multimodal model rejection
//! of hydrated media must still trigger the MediaAssist fallback retry.
//!
//! Kept in its own file so `rust_executor_session_tests.rs` stays within the
//! changed-file size limit; the loopback-provider and delivery helpers are
//! shared from `rust_executor_session_tests` so both files drive the same
//! mock executor path.

use std::sync::Arc;

use serde_json::json;
use tauri_mcp_agent_lib::agent::llm::rust_executor::{configure, dispatch_completion};
use tauri_mcp_agent_lib::mcp::types::MCPContent;

use crate::integration::rust_executor_session_tests::{
    body_has_media, config, deliver_to, fail_body_then_sse, install_settings, message,
    mock_provider, request, text_of, text_reply, tool_call_reply, wait_for, RecordingSink,
    PROVIDER, TEST_GUARD,
};

/// Tool-produced images externalized to workspace `file://` URIs (`data: None`)
/// must be hydrated back to base64 before the provider request is built,
/// instead of being silently replaced with
/// `[unresolved image omitted from multimodal request: ...]`.
#[tokio::test]
async fn externalized_tool_result_image_is_hydrated_for_multimodal_request() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[("advancedSettings", json!({ "maxRetries": 0 }))]).await;
    tauri_mcp_agent_lib::agent::llm::rust_executor::media_assist_fallback::clear_strip_route_memory(
    );

    let session_id = "rust-executor-tool-media-hydrate-3316";
    // Minimal 1x1 PNG bytes encoded as base64.
    let raw_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let externalized = tauri_mcp_agent_lib::agent::tools::externalize_media_content_for_storage(
        session_id,
        vec![
            MCPContent::Text {
                text: "Screenshot captured successfully.".to_string(),
            },
            MCPContent::Image {
                data: Some(raw_png_b64.to_string()),
                uri: None,
                mime_type: "image/png".to_string(),
            },
        ],
    )
    .await
    .expect("externalize_media_content_for_storage should persist tool image");

    // Confirm storage stripped inline base64 and left a workspace file:// URI.
    match &externalized[1] {
        MCPContent::Image { data, uri, .. } => {
            assert!(
                data.is_none(),
                "stored tool media must not keep inline data"
            );
            assert!(
                uri.as_deref().is_some_and(|u| u.starts_with("file://")),
                "stored tool media must have a file:// URI"
            );
        }
        other => panic!("expected externalized Image content, got {other:?}"),
    }

    let provider = mock_provider(vec![
        tool_call_reply("browser__takeScreenshot"),
        text_reply("I see the screenshot."),
    ])
    .await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message(session_id, "u1", "user", "take a screenshot", 1_000);

    dispatch_completion(
        &request(session_id, "resp-1", PROVIDER, vec![user.clone()]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the tool-call turn", || {
        !sink.responses.lock().unwrap().is_empty()
    })
    .await;
    let assistant_turn = sink.responses.lock().unwrap()[0].clone();
    let call_id = assistant_turn.tool_calls.as_ref().unwrap()[0].id.clone();

    let mut tool_result = message(session_id, "t1", "tool", "", 2_000);
    tool_result.tool_call_id = Some(call_id);
    tool_result.content = externalized;

    dispatch_completion(
        &request(
            session_id,
            "resp-2",
            PROVIDER,
            vec![user, assistant_turn, tool_result],
        ),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the vision answer", || {
        sink.responses.lock().unwrap().len() == 2
    })
    .await;

    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let second_body = &requests[1];
    assert!(
        body_has_media(second_body),
        "externalized tool image must be hydrated into the outbound multimodal request: {second_body}"
    );
    let serialized = second_body.to_string();
    assert!(
        serialized.contains(&format!("data:image/png;base64,{raw_png_b64}")),
        "outbound payload must contain the base64-inlined image data URL"
    );
    assert!(
        !serialized.contains("[unresolved image omitted from multimodal request"),
        "outbound payload must not silently omit the hydrated tool image"
    );
    drop(requests);
    assert_eq!(
        text_of(&sink.responses.lock().unwrap()[1]),
        "I see the screenshot."
    );

    // Clean up the session workspace the externalized media was written to,
    // matching `externalize_then_hydrate_roundtrip_restores_tool_image_for_llm`.
    if let Ok(manager) = tauri_mcp_agent_lib::session::get_session_manager() {
        let _ = std::fs::remove_dir_all(manager.get_session_workspace_dir_by_id(session_id));
    }
}

/// When a non-multimodal model rejects a hydrated tool-result image (#3090),
/// the MediaAssist fallback must still retry once without media instead of
/// failing the turn.
#[tokio::test]
async fn externalized_tool_result_image_triggers_media_assist_fallback_on_rejection() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[("advancedSettings", json!({ "maxRetries": 0 }))]).await;
    tauri_mcp_agent_lib::agent::llm::rust_executor::media_assist_fallback::clear_strip_route_memory(
    );

    let session_id = "rust-executor-tool-media-fallback-3316";
    let raw_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let externalized = tauri_mcp_agent_lib::agent::tools::externalize_media_content_for_storage(
        session_id,
        vec![
            MCPContent::Text {
                text: "Screenshot captured.".to_string(),
            },
            MCPContent::Image {
                data: Some(raw_png_b64.to_string()),
                uri: None,
                mime_type: "image/png".to_string(),
            },
        ],
    )
    .await
    .expect("externalize_media_content_for_storage should persist tool image");

    let provider = fail_body_then_sse(
        1,
        400,
        "model does not support image input",
        text_reply("fallback ok"),
    )
    .await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));

    let mut tool_result = message(session_id, "t1", "tool", "", 1_000);
    tool_result.tool_call_id = Some("call-1".to_string());
    tool_result.content = externalized;

    dispatch_completion(
        &request(session_id, "resp-1", PROVIDER, vec![tool_result]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the fallback answer", || {
        !sink.responses.lock().unwrap().is_empty()
    })
    .await;

    let requests = provider.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        2,
        "must retry once stripped after rejection"
    );
    assert!(
        body_has_media(&requests[0]),
        "first attempt must send the hydrated tool image"
    );
    assert!(
        !body_has_media(&requests[1]),
        "retry must strip the rejected media"
    );
    drop(requests);
    assert_eq!(text_of(&sink.responses.lock().unwrap()[0]), "fallback ok");
    tauri_mcp_agent_lib::agent::llm::rust_executor::media_assist_fallback::clear_strip_route_memory(
    );

    // Clean up the session workspace the externalized media was written to,
    // matching `externalize_then_hydrate_roundtrip_restores_tool_image_for_llm`.
    if let Ok(manager) = tauri_mcp_agent_lib::session::get_session_manager() {
        let _ = std::fs::remove_dir_all(manager.get_session_workspace_dir_by_id(session_id));
    }
}
