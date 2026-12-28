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

use serde_json::{json, Value};
use tauri_mcp_agent_lib::agent::llm::rust_executor::{
    configure, dispatch_compaction, dispatch_completion,
};
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::models::chat::Message;

use crate::integration::rust_executor_session_tests::{
    body_has_media, compact_request, config, deliver_to, fail_body_then_sse, install_settings,
    message, mock_provider, request, text_of, text_reply, tool_call_reply, wait_for, RecordingSink,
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

/// #3855: the normal completion and the preflight compaction share one
/// outbound media pipeline (`prepare_outbound_media_messages`). A history
/// with 17 inline images — one more than the removed #3500 budget — must
/// reach the provider unchanged on both paths: the proactive item cap is
/// gone, the default token gate (49152) does not fire at the fixture's
/// estimate (17 media placeholders are far below it), and neither body
/// carries a "Historical media omitted" placeholder. The media parts of the
/// two bodies must be identical.
#[tokio::test]
async fn normal_completion_and_compaction_send_identical_media_pipelines() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[("advancedSettings", json!({ "maxRetries": 0 }))]).await;
    tauri_mcp_agent_lib::agent::llm::rust_executor::media_assist_fallback::clear_strip_route_memory(
    );

    let session_id = "rust-executor-shared-media-pipeline-3855";
    let provider = mock_provider(vec![
        text_reply("All seventeen received."),
        text_reply("A tidy summary."),
    ])
    .await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));

    let user = user_message_with_images(session_id, "u1", 17);

    dispatch_completion(
        &request(session_id, "resp-1", PROVIDER, vec![user.clone()]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the completion turn", || {
        !sink.responses.lock().unwrap().is_empty()
    })
    .await;

    let mut compact = compact_request(session_id);
    compact.messages.push(user);
    dispatch_compaction(&compact, deliver_to(&sink))
        .await
        .unwrap();
    wait_for("the compaction summary", || {
        !sink.compactions.lock().unwrap().is_empty()
    })
    .await;

    let requests = provider.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        2,
        "one completion request and one compaction request must reach the provider"
    );

    let completion_urls = image_urls(&requests[0]);
    let compaction_urls = image_urls(&requests[1]);
    for (name, body, urls) in [
        ("completion", &requests[0], &completion_urls),
        ("compaction", &requests[1], &compaction_urls),
    ] {
        assert_eq!(
            urls.len(),
            17,
            "{name}: all 17 inline images must survive the shared outbound pipeline (#3855 removed the 16-item cap): {body}"
        );
        let serialized = body.to_string();
        assert!(
            !serialized.contains("Historical media omitted"),
            "{name}: the proactive media-budget placeholder must be gone (#3855)"
        );
        assert!(
            urls.iter().all(|url| url == "data:image/png;base64,AAAA"),
            "{name}: every image must keep its inline data URL: {urls:?}"
        );
    }
    assert_eq!(
        completion_urls, compaction_urls,
        "completion and compaction must produce identical media parts"
    );
    drop(requests);

    tauri_mcp_agent_lib::agent::llm::rust_executor::media_assist_fallback::clear_strip_route_memory(
    );
}

/// A user message carrying `count` inline PNG images (base64 "AAAA").
fn user_message_with_images(session_id: &str, id: &str, count: usize) -> Message {
    let mut content = vec![MCPContent::Text {
        text: "look at all of these".to_string(),
    }];
    content.extend((0..count).map(|_| MCPContent::Image {
        data: Some("AAAA".to_string()),
        uri: None,
        mime_type: "image/png".to_string(),
    }));
    Message {
        id: id.to_string(),
        session_id: session_id.to_string(),
        role: "user".to_string(),
        content,
        tool_calls: None,
        tool_call_id: None,
        is_streaming: Some(false),
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage: None,
        prompt_tokens: None,
        created_at: 1_000,
        updated_at: 1_000,
        source: None,
        error: None,
        metadata: None,
    }
}

/// Collects every OpenAI-style `image_url` part URL in a request body at any
/// nesting depth, so the assertion does not depend on the body shape.
fn image_urls(value: &Value) -> Vec<String> {
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if map.get("type").and_then(Value::as_str) == Some("image_url") {
                    if let Some(url) = map
                        .get("image_url")
                        .and_then(|part| part.get("url"))
                        .and_then(Value::as_str)
                    {
                        out.push(url.to_string());
                    }
                }
                for nested in map.values() {
                    walk(nested, out);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(value, &mut out);
    out
}
