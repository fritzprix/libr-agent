use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tauri_mcp_agent_lib::agent::events::AgentEvent;
use tauri_mcp_agent_lib::agent::llm::rust_executor::{
    configure, dispatch_compaction, dispatch_completion, Endpoint, ExecutorConfig,
};
use tauri_mcp_agent_lib::agent::llm::types::AgentRuntimeError;

use warp::Filter;

use super::harness::{
    compact_request, compact_request_with_tools, config, deliver_to, empty_reply, failing_provider,
    install_settings, message, mock_provider, request, text_of, text_reply, text_reply_with_cache,
    tool_call_reply, wait_for, RecordingSink, PROVIDER, TEST_GUARD,
};

/// A loopback server that records POST /v1/messages (the Anthropic Messages
/// path, `{base_url}/messages`) and answers with an empty Messages body.
async fn mock_anthropic_messages() -> (Endpoint, Arc<Mutex<Vec<Value>>>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let route = warp::post()
        .and(warp::path!("v1" / "messages"))
        .and(warp::body::json())
        .map(move |body: Value| {
            seen.lock().unwrap().push(body);
            warp::reply::json(&json!({"content": []}))
        });
    let (addr, server): (SocketAddr, _) = warp::serve(route).bind_ephemeral(([127, 0, 0, 1], 0));
    tokio::spawn(server);
    (
        Endpoint {
            base_url: format!("http://{addr}/v1"),
            api_key: None,
        },
        requests,
    )
}

/// A tool-call turn reaches the session as an assistant turn, and the tool
/// result goes back to the provider paired with that call.
#[tokio::test]
async fn a_tool_call_turn_is_delivered_and_its_result_is_sent_back_paired() {
    let _guard = TEST_GUARD.lock().await;
    let session_id = "rust-executor-tool-turn";
    let provider = mock_provider(vec![
        tool_call_reply("playbook__listPlaybooks"),
        text_reply("All done."),
    ])
    .await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message(session_id, "u1", "user", "list the playbooks", 1_000);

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
    let turn = sink.responses.lock().unwrap()[0].clone();
    assert_eq!(turn.id, "resp-1");
    let calls = turn.tool_calls.clone().expect("a tool call");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].function.name, "playbook__listPlaybooks");

    // The session runs the tool and asks again with the result in the history.
    let mut result = message(session_id, "t1", "tool", "[]", 2_000);
    result.tool_call_id = Some(calls[0].id.clone());
    let follow_up = request(session_id, "resp-2", PROVIDER, vec![user, turn, result]);
    dispatch_completion(&follow_up, deliver_to(&sink))
        .await
        .unwrap();
    wait_for("the final answer", || {
        sink.responses.lock().unwrap().len() == 2
    })
    .await;

    assert_eq!(text_of(&sink.responses.lock().unwrap()[1]), "All done.");
    let requests = provider.requests.lock().unwrap();
    let second = requests[1]["messages"].as_array().unwrap();
    let tool_message = second
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("the tool result is sent back");
    assert_eq!(tool_message["tool_call_id"], calls[0].id.as_str());
}

/// The turn streams out as ordered deltas for the session and response, and
/// the delivered message is the same answer the deltas add up to.
#[tokio::test]
async fn a_turn_streams_ordered_deltas_before_its_final_message() {
    let _guard = TEST_GUARD.lock().await;
    let session_id = "rust-executor-stream";
    let provider = mock_provider(vec![vec![
        json!({"choices":[{"delta":{"reasoning_content":"Think. "}}]}),
        json!({"choices":[{"delta":{"reasoning_content":"Done."}}]}),
        json!({"choices":[{"delta":{"content":"Hel"}}]}),
        json!({"choices":[{"delta":{"content":"lo"},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":3,"total_tokens":8}}),
    ]])
    .await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message(session_id, "u1", "user", "hi", 1_000);

    dispatch_completion(
        &request(session_id, "resp-stream", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the streamed turn", || {
        !sink.responses.lock().unwrap().is_empty()
    })
    .await;

    let events = sink.stream_events.lock().unwrap();
    let mut thinking = String::new();
    let mut content = String::new();
    let mut last_phase = 0;
    for event in events.iter() {
        let AgentEvent::LlmStreamDelta {
            session_id: event_session,
            response_message_id,
            provider: event_provider,
            delta,
            ..
        } = event
        else {
            panic!("only stream deltas are expected: {event:?}");
        };
        assert_eq!(event_session, session_id);
        assert_eq!(response_message_id, "resp-stream");
        assert_eq!(event_provider, PROVIDER);
        if let Some(text) = &delta.thinking {
            assert_eq!(last_phase, 0, "reasoning comes before the answer");
            thinking.push_str(text);
        }
        if let Some(text) = &delta.content {
            last_phase = 1;
            content.push_str(text);
        }
    }
    assert_eq!(thinking, "Think. Done.");
    assert_eq!(content, "Hello");
    let delivered = sink.responses.lock().unwrap()[0].clone();
    assert_eq!(text_of(&delivered), content);
    assert_eq!(delivered.thinking.as_deref(), Some(thinking.as_str()));
}

#[tokio::test]
async fn a_provider_the_executor_cannot_run_fails_with_a_named_error() {
    let _guard = TEST_GUARD.lock().await;
    let provider = mock_provider(vec![text_reply("unused")]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message("s", "u1", "user", "hello", 1_000);

    let error = dispatch_completion(
        &request("s", "resp-1", "mistral", vec![user]),
        deliver_to(&sink),
    )
    .await
    .expect_err("nothing can answer a Mistral request anymore");

    assert_eq!(
        error_code(&error),
        Some("RUST_EXECUTOR_UNSUPPORTED_PROVIDER")
    );
    assert!(error.display_message.contains("mistral"));
    assert!(provider.requests.lock().unwrap().is_empty());
    assert!(sink.responses.lock().unwrap().is_empty());
}

/// #3094: a compaction with no parent request has no model to call, so it
/// fails with a named error instead of going anywhere.
#[tokio::test]
async fn a_compaction_without_a_parent_fails_with_a_named_error() {
    let _guard = TEST_GUARD.lock().await;
    let provider = mock_provider(vec![text_reply("unused")]).await;
    let _config = configure(config(provider.endpoint.clone()));
    let mut request = compact_request("s-no-parent");
    request.parent_request = None;

    let error = dispatch_compaction(&request, || None)
        .await
        .expect_err("no parent request means there is no model to call");

    assert_eq!(
        error_code(&error),
        Some("RUST_EXECUTOR_NO_COMPACTION_PARENT")
    );
    assert!(provider.requests.lock().unwrap().is_empty());
}

/// A compaction round trip delivers the summary with its usage, and the
/// request the provider sees keeps the parent's tool declarations with
/// calling disabled (`tool_choice: "none"`), so the prompt-cache prefix
/// still matches the parent turn (#3298).
#[tokio::test]
async fn a_compaction_round_trip_delivers_the_summary_and_its_usage() {
    let _guard = TEST_GUARD.lock().await;
    let session_id = "rust-executor-compaction";
    let provider = mock_provider(vec![text_reply_with_cache("A tidy summary.", 8)]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));

    dispatch_compaction(&compact_request_with_tools(session_id), deliver_to(&sink))
        .await
        .unwrap();
    wait_for("the compaction summary", || {
        !sink.compactions.lock().unwrap().is_empty()
    })
    .await;

    let (summary, meta) = sink.compactions.lock().unwrap()[0].clone();
    assert_eq!(summary, "A tidy summary.");
    assert_eq!(meta.finish_reason.as_deref(), Some("stop"));
    assert_eq!(meta.prompt_tokens, Some(12));
    assert_eq!(meta.completion_tokens, Some(4));
    assert_eq!(meta.total_tokens, Some(16));
    // The provider's cached-token count rides through to the meta (#3298).
    assert_eq!(meta.cached_prompt_tokens, Some(8));

    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    // The declarations stay in the request, with calling disabled.
    assert_eq!(requests[0]["tools"].as_array().map(Vec::len), Some(1));
    assert_eq!(requests[0]["tool_choice"], json!("none"));
    // The parent request's system prompt is carried over as one system
    // message ahead of the two messages being compacted.
    let messages = requests[0]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["role"].as_str(), Some("system"));
    assert_eq!(messages[0]["content"].as_str(), Some("rust executor test"));
    assert_eq!(messages[1]["role"].as_str(), Some("user"));
    assert_eq!(messages[2]["role"].as_str(), Some("assistant"));
}

/// #3298: Ollama has no reliable `tool_choice: none`; a compaction request
/// for Ollama omits the tool list entirely instead.
#[tokio::test]
async fn a_compaction_for_ollama_omits_the_tool_list() {
    let _guard = TEST_GUARD.lock().await;
    let session_id = "rust-executor-compaction-ollama";
    let provider = mock_provider(vec![text_reply("A tidy summary.")]).await;
    // Ollama talks to the server root and appends `/v1/chat/completions`
    // itself, so the endpoint override drops the mock's `/v1` suffix.
    let server_root = Endpoint {
        base_url: provider
            .endpoint
            .base_url
            .trim_end_matches("/v1")
            .to_string(),
        api_key: None,
    };
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(server_root));
    let mut request = compact_request_with_tools(session_id);
    request
        .parent_request
        .as_mut()
        .expect("the helper builds a parent request")
        .provider = "ollama".to_string();

    dispatch_compaction(&request, deliver_to(&sink))
        .await
        .unwrap();
    wait_for("the compaction summary", || {
        !sink.compactions.lock().unwrap().is_empty()
    })
    .await;

    assert_eq!(sink.compactions.lock().unwrap()[0].0, "A tidy summary.");
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].get("tools").is_none(),
        "ollama must not receive tools: {:#}",
        requests[0]
    );
    assert!(requests[0].get("tool_choice").is_none());
}

/// An HTTP failure from the provider reaches `compact_error`, not a summary.
#[tokio::test]
async fn a_failing_compaction_call_is_reported_through_compact_error() {
    let _guard = TEST_GUARD.lock().await;
    let session_id = "rust-executor-compaction-error";
    let (endpoint, requests) = failing_provider(502).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(endpoint));

    dispatch_compaction(&compact_request(session_id), deliver_to(&sink))
        .await
        .unwrap();
    wait_for("the compaction error", || {
        !sink.compact_errors.lock().unwrap().is_empty()
    })
    .await;

    assert!(sink.compact_errors.lock().unwrap()[0].contains("HTTP 502"));
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(sink.compactions.lock().unwrap().is_empty());
}

/// The executor took the request but the app has no session manager: the
/// request fails with a named error instead of being dropped. The lookup is
/// passed in because a mock handle cannot reach app state (see the module docs).
fn error_code(error: &AgentRuntimeError) -> Option<&str> {
    error
        .details
        .as_ref()
        .and_then(|details| details.error_code.as_deref())
}

#[tokio::test]
async fn a_completion_without_a_session_manager_fails_with_a_named_error() {
    let _guard = TEST_GUARD.lock().await;
    let provider = mock_provider(vec![text_reply("unused")]).await;
    let _config = configure(config(provider.endpoint.clone()));
    let user = message("s", "u1", "user", "hello", 1_000);

    let error = dispatch_completion(&request("s", "resp-1", PROVIDER, vec![user]), || None)
        .await
        .expect_err("no session manager means nothing can receive the result");

    assert_eq!(error_code(&error), Some("RUST_EXECUTOR_NO_SESSION_MANAGER"));
    assert!(
        provider.requests.lock().unwrap().is_empty(),
        "no provider call may be made for a result nobody can receive"
    );
}

#[tokio::test]
async fn a_compaction_without_a_session_manager_fails_with_a_named_error() {
    let _guard = TEST_GUARD.lock().await;
    let provider = mock_provider(vec![text_reply("unused")]).await;
    let _config = configure(config(provider.endpoint.clone()));

    let error = dispatch_compaction(&compact_request("s"), || None)
        .await
        .expect_err("no session manager means nothing can receive the summary");

    assert_eq!(error_code(&error), Some("RUST_EXECUTOR_NO_SESSION_MANAGER"));
    assert!(provider.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn empty_completion_is_retried_once_then_delivers_text() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[("advancedSettings", json!({ "maxRetries": 0 }))]).await;
    let provider = mock_provider(vec![empty_reply(), text_reply("recovered")]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message("s-empty-ok", "u1", "user", "hi", 1_000);

    dispatch_completion(
        &request("s-empty-ok", "resp-1", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the recovered answer", || {
        !sink.responses.lock().unwrap().is_empty()
    })
    .await;

    assert_eq!(text_of(&sink.responses.lock().unwrap()[0]), "recovered");
    assert_eq!(provider.requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn empty_completion_twice_fails_with_empty_response_code() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[("advancedSettings", json!({ "maxRetries": 0 }))]).await;
    let provider = mock_provider(vec![empty_reply(), empty_reply()]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message("s-empty-err", "u1", "user", "hi", 1_000);

    dispatch_completion(
        &request("s-empty-err", "resp-1", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the empty-response error", || {
        !sink.llm_errors.lock().unwrap().is_empty()
    })
    .await;

    assert_eq!(provider.requests.lock().unwrap().len(), 2);
    assert!(sink.responses.lock().unwrap().is_empty());
    assert_eq!(
        error_code(&sink.llm_errors.lock().unwrap()[0]),
        Some("RUST_EXECUTOR_EMPTY_RESPONSE")
    );
}

#[tokio::test]
async fn configured_anthropic_base_url_routes_to_rust() {
    let _guard = TEST_GUARD.lock().await;
    let (endpoint, requests) = mock_anthropic_messages().await;
    let _settings = install_settings(&[(
        "serviceConfigs",
        json!({ "anthropic": { "apiKey": "sk-ant", "baseUrl": endpoint.base_url.clone() } }),
    )])
    .await;
    // No endpoint_override: the Rust path must reach the Settings Base URL.
    let _config = configure(ExecutorConfig::default());
    let sink = Arc::new(RecordingSink::default());
    let user = message("s-abase", "u1", "user", "hi", 1_000);
    let _ = dispatch_completion(
        &request("s-abase", "resp-1", "anthropic", vec![user]),
        deliver_to(&sink),
    )
    .await;
    // Before #2797 an Anthropic session with a custom Base URL stayed on the
    // WebView (the URL would be ignored) and failed without one. Now the Rust
    // executor honors the configured URL, so the Messages request must reach
    // it — the recorded body is the proof of the route.
    wait_for(
        "the Rust path to call the configured Anthropic Base URL",
        || !requests.lock().unwrap().is_empty(),
    )
    .await;
    let body = requests.lock().unwrap()[0].clone();
    assert_eq!(body["model"], "mock-model");
}

#[tokio::test]
async fn default_max_output_tokens_is_sent_when_request_omits_max_tokens() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[(
        "advancedSettings",
        json!({ "defaultMaxOutputTokens": 2048, "maxRetries": 0 }),
    )])
    .await;
    let provider = mock_provider(vec![text_reply("ok")]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message("s-max", "u1", "user", "hi", 1_000);

    dispatch_completion(
        &request("s-max", "resp-1", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the answer", || !sink.responses.lock().unwrap().is_empty()).await;

    let body = &provider.requests.lock().unwrap()[0];
    assert_eq!(body["max_completion_tokens"], 2048);
}

/// #3342: the companion of the default test above — when the request carries
/// an explicit `max_tokens` (what the per-run `--max-output-tokens` override
/// becomes after the session override reaches `CompletionRequest`), the
/// executor sends that value instead of the profile default.
#[tokio::test]
async fn explicit_request_max_tokens_overrides_the_default_in_body() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[(
        "advancedSettings",
        json!({ "defaultMaxOutputTokens": 2048, "maxRetries": 0 }),
    )])
    .await;
    let provider = mock_provider(vec![text_reply("ok")]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message("s-max-explicit", "u1", "user", "hi", 1_000);

    let mut req = request("s-max-explicit", "resp-1", PROVIDER, vec![user]);
    req.max_tokens = Some(32_000);

    dispatch_completion(&req, deliver_to(&sink)).await.unwrap();
    wait_for("the answer", || !sink.responses.lock().unwrap().is_empty()).await;

    let body = &provider.requests.lock().unwrap()[0];
    assert_eq!(body["max_completion_tokens"], 32_000);
}

/// #3381: compaction keeps the configured reasoning effort by default, so the
/// provider sees `reasoning_effort` on the compaction turn and the prompt-cache
/// prefix stays valid. The legacy `thinking` parameter is still never sent, and
/// the configured token limit still applies.
#[tokio::test]
async fn compaction_request_preserves_reasoning_effort_and_token_limit() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[(
        "advancedSettings",
        json!({ "thinkingEffort": "high", "defaultMaxOutputTokens": 1024 }),
    )])
    .await;
    let provider = mock_provider(vec![text_reply("summary")]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));

    dispatch_compaction(&compact_request("s-compact-think"), deliver_to(&sink))
        .await
        .unwrap();
    wait_for("the compaction summary", || {
        !sink.compactions.lock().unwrap().is_empty()
    })
    .await;

    let body = &provider.requests.lock().unwrap()[0];
    assert_eq!(body["reasoning_effort"], json!("high"));
    assert!(body.get("thinking").is_none());
    assert_eq!(body["max_completion_tokens"], 1024);
}

#[tokio::test]
async fn streamed_completion_records_usage_timing_details_on_saved_message() {
    let _guard = TEST_GUARD.lock().await;
    let session_id = "rust-executor-usage-timing";
    let provider = mock_provider(vec![text_reply("Hello with timing.")]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message(session_id, "u1", "user", "hi", 1_000);

    dispatch_completion(
        &request(session_id, "resp-timing-1", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the timed answer", || {
        !sink.responses.lock().unwrap().is_empty()
    })
    .await;

    let turn = sink.responses.lock().unwrap()[0].clone();
    let usage = turn.usage.expect("saved assistant message carries usage");
    let details = usage
        .get("details")
        .expect("saved usage carries timing details");
    let eval_duration = details
        .get("evalDuration")
        .and_then(Value::as_f64)
        .expect("evalDuration is a number");
    assert!(
        eval_duration > 0.0,
        "expected evalDuration > 0, got {eval_duration}"
    );
    assert!(
        details
            .get("promptEvalDuration")
            .and_then(Value::as_f64)
            .is_some_and(|ms| ms >= 0.0),
        "expected non-negative promptEvalDuration, got {details}"
    );
    assert!(
        details
            .get("timeToFirstToken")
            .and_then(Value::as_f64)
            .is_some_and(|ms| ms >= 0.0),
        "expected non-negative timeToFirstToken, got {details}"
    );
}

/// #3538 G1.3: a dispatch for a session cancelled while queued for the
/// provider slot ends the turn quietly — no `llm_error` is delivered, because
/// the cancel path owns the settlement.
#[tokio::test]
async fn a_cancelled_dispatch_ends_quietly_without_llm_error() {
    use std::collections::HashMap;
    use tauri_mcp_agent_lib::agent::context::registry::ContextRegistry;
    use tauri_mcp_agent_lib::agent::state::AgentSession;
    use tauri_mcp_agent_lib::repositories::{SessionMetadata, SessionStatus};
    use tauri_mcp_agent_lib::{init_active_sessions, try_get_active_sessions};
    use tokio::sync::RwLock;

    let _guard = TEST_GUARD.lock().await;
    let session_id = "rust-executor-quiet-cancel";

    // Global active map (init-once per binary, like circuit_breaker_short_circuit_tests).
    let sessions = if let Some(existing) = try_get_active_sessions() {
        existing.clone()
    } else {
        let sessions = Arc::new(RwLock::new(HashMap::new()));
        init_active_sessions(sessions.clone());
        sessions
    };

    let now = chrono::Utc::now().timestamp_millis();
    let metadata = SessionMetadata {
        id: session_id.to_string(),
        name: Some(format!("session-{session_id}")),
        status: SessionStatus::Busy,
        model: "mock-model".to_string(),
        provider: PROVIDER.to_string(),
        assistant_id: None,
        parent_session_id: None,
        lineage_id: None,
        depth: None,
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: now,
        updated_at: now,
        last_viewed_at: None,
        last_message_at: None,
        last_attention_at: None,
        last_attention_reason: None,
        is_bookmarked: false,
        execution_mode: tauri_mcp_agent_lib::agent::ExecutionMode::Normal,
        workspace_override: None,
        workspace_isolation:
            tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    };
    let mut session = AgentSession::new(metadata, Arc::new(ContextRegistry::new()), None);
    session.cancellation_token.cancel();
    sessions
        .write()
        .await
        .insert(session_id.to_string(), session);

    let provider = mock_provider(vec![text_reply("never reached")]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message(session_id, "u1", "user", "hello", 1_000);

    dispatch_completion(
        &request(session_id, "resp-qc", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();

    // The spawned task must fail at the slot seam (already cancelled, so the
    // acquire is rejected before it can take a permit) and return quietly. A
    // regression would deliver within milliseconds, so a short settle window
    // reliably catches it.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        sink.responses.lock().unwrap().is_empty(),
        "a quiet abort must not deliver a response"
    );
    let events = sink.events.lock().unwrap().clone();
    assert!(
        events.is_empty(),
        "a quiet abort must not emit delivery events, got: {events:?}"
    );

    sessions.write().await.remove(session_id);
}
