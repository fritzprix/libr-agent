use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri_mcp_agent_lib::agent::events::AgentEvent;
use tauri_mcp_agent_lib::agent::llm::rust_executor::{configure, dispatch_completion, Endpoint};

use warp::Filter;

use super::harness::{
    config, deliver_to, failing_provider, install_settings, message, mock_provider, request, sse,
    text_of, text_reply, wait_for, MockProvider, RecordingSink, PROVIDER, TEST_GUARD,
};

/// First `fail_count` POSTs get `status`; later ones get `reply` as SSE.
async fn fail_then_sse(fail_count: usize, status: u16, reply: Vec<Value>) -> MockProvider {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let counter = Arc::new(AtomicUsize::new(0));
    let route = warp::post()
        .and(warp::path!("v1" / "chat" / "completions"))
        .and(warp::body::json())
        .map(move |body: Value| {
            seen.lock().unwrap().push(body);
            let index = counter.fetch_add(1, Ordering::SeqCst);
            if index < fail_count {
                return warp::http::Response::builder()
                    .status(status)
                    .header("content-type", "text/plain")
                    .body("provider exploded".to_string())
                    .unwrap();
            }
            sse(&reply)
        });
    let (addr, server): (SocketAddr, _) = warp::serve(route).bind_ephemeral(([127, 0, 0, 1], 0));
    tokio::spawn(server);
    MockProvider {
        endpoint: Endpoint {
            base_url: format!("http://{addr}/v1"),
            api_key: None,
        },
        requests,
    }
}

#[tokio::test]
async fn fallback_model_answers_when_primary_fails() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[
        (
            "advancedSettings",
            json!({ "maxRetries": 0, "retryDelay": 1 }),
        ),
        (
            "fallbackModel",
            json!({ "provider": "openai", "model": "fallback-model" }),
        ),
    ])
    .await;
    // Primary attempt fails once; fallback (RetryPolicy::NONE) then succeeds.
    let provider = fail_then_sse(1, 500, text_reply("from fallback")).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message("s-fb-ok", "u1", "user", "hi", 1_000);

    dispatch_completion(
        &request("s-fb-ok", "resp-1", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the fallback answer", || {
        !sink.responses.lock().unwrap().is_empty()
    })
    .await;

    assert_eq!(text_of(&sink.responses.lock().unwrap()[0]), "from fallback");
    assert_eq!(provider.requests.lock().unwrap().len(), 2);
}

/// #2961 G1.1: a rejected primary request (HTTP 400) reaches the chat as
/// exactly one notice — before the fallback answer — naming the status and
/// the fallback model, with the raw server error.
#[tokio::test]
async fn a_rejected_primary_emits_one_fallback_notice_before_the_fallback_answer() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[
        (
            "advancedSettings",
            json!({ "maxRetries": 0, "retryDelay": 1 }),
        ),
        (
            "fallbackModel",
            json!({ "provider": "openai", "model": "fallback-model" }),
        ),
    ])
    .await;
    let provider = fail_then_sse(1, 400, text_reply("from fallback")).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message("s-fb-notice", "u1", "user", "hi", 1_000);

    dispatch_completion(
        &request("s-fb-notice", "resp-1", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the fallback answer", || {
        !sink.responses.lock().unwrap().is_empty()
    })
    .await;

    let notices = sink.fallback_notices.lock().unwrap();
    assert_eq!(notices.len(), 1, "one fallback must be one notice");
    match &notices[0] {
        AgentEvent::LlmFallbackNotice {
            session_id,
            status_code,
            fallback_provider,
            fallback_model,
            error_message,
        } => {
            assert_eq!(session_id, "s-fb-notice");
            assert_eq!(*status_code, Some(400));
            assert_eq!(fallback_provider, "openai");
            assert_eq!(fallback_model, "fallback-model");
            assert!(
                error_message.contains("HTTP 400"),
                "the raw server error names the status: {error_message}"
            );
        }
        other => panic!("not a fallback notice: {other:?}"),
    }
    // The notice arrives before the answer settles the session.
    let events = sink.events.lock().unwrap();
    assert_eq!(
        events.first().map(String::as_str),
        Some("llm_fallback_notice")
    );
    assert_eq!(events.last().map(String::as_str), Some("llm_response"));
}

/// #2961 acceptance: when no fallback runs, no notice appears.
#[tokio::test]
async fn a_succeeded_primary_emits_no_fallback_notice() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[
        (
            "advancedSettings",
            json!({ "maxRetries": 0, "retryDelay": 1 }),
        ),
        (
            "fallbackModel",
            json!({ "provider": "openai", "model": "fallback-model" }),
        ),
    ])
    .await;
    let provider = mock_provider(vec![text_reply("from primary")]).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message("s-fb-none", "u1", "user", "hi", 1_000);

    dispatch_completion(
        &request("s-fb-none", "resp-1", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the primary answer", || {
        !sink.responses.lock().unwrap().is_empty()
    })
    .await;

    assert_eq!(text_of(&sink.responses.lock().unwrap()[0]), "from primary");
    assert!(sink.fallback_notices.lock().unwrap().is_empty());
}

/// #2961: a primary failure with no fallback configured errors out with no notice.
#[tokio::test]
async fn no_fallback_configured_emits_no_fallback_notice() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[(
        "advancedSettings",
        json!({ "maxRetries": 0, "retryDelay": 1 }),
    )])
    .await;
    let provider = fail_then_sse(1, 400, text_reply("unused")).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message("s-fb-nocfg", "u1", "user", "hi", 1_000);

    dispatch_completion(
        &request("s-fb-nocfg", "resp-1", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the primary failure", || {
        !sink.llm_errors.lock().unwrap().is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert!(sink.responses.lock().unwrap().is_empty());
    assert!(sink.fallback_notices.lock().unwrap().is_empty());
}

#[tokio::test]
async fn fallback_skipped_when_same_provider_and_model() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[
        (
            "advancedSettings",
            json!({ "maxRetries": 0, "retryDelay": 1 }),
        ),
        (
            "fallbackModel",
            json!({ "provider": PROVIDER, "model": "mock-model" }),
        ),
    ])
    .await;
    let provider = fail_then_sse(1, 500, text_reply("unused")).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message("s-fb-same", "u1", "user", "hi", 1_000);

    dispatch_completion(
        &request("s-fb-same", "resp-1", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the primary failure", || {
        provider.requests.lock().unwrap().len() >= 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert_eq!(provider.requests.lock().unwrap().len(), 1);
    assert!(sink.responses.lock().unwrap().is_empty());
    assert!(sink.fallback_notices.lock().unwrap().is_empty());
}

#[tokio::test]
async fn fallback_skipped_when_unsupported() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[
        (
            "advancedSettings",
            json!({ "maxRetries": 0, "retryDelay": 1 }),
        ),
        (
            "fallbackModel",
            json!({ "provider": "mistral", "model": "mistral-large" }),
        ),
    ])
    .await;
    let provider = fail_then_sse(1, 500, text_reply("unused")).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(provider.endpoint.clone()));
    let user = message("s-fb-unsup", "u1", "user", "hi", 1_000);

    dispatch_completion(
        &request("s-fb-unsup", "resp-1", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("the primary failure", || {
        provider.requests.lock().unwrap().len() >= 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert_eq!(provider.requests.lock().unwrap().len(), 1);
    assert!(sink.responses.lock().unwrap().is_empty());
    assert!(sink.fallback_notices.lock().unwrap().is_empty());
}

#[tokio::test]
async fn fallback_returns_primary_error_when_fallback_also_fails() {
    let _guard = TEST_GUARD.lock().await;
    let _settings = install_settings(&[
        (
            "advancedSettings",
            json!({ "maxRetries": 0, "retryDelay": 1 }),
        ),
        (
            "fallbackModel",
            json!({ "provider": "openai", "model": "fallback-model" }),
        ),
    ])
    .await;
    let (endpoint, requests) = failing_provider(500).await;
    let sink = Arc::new(RecordingSink::default());
    let _config = configure(config(endpoint));
    let user = message("s-fb-both", "u1", "user", "hi", 1_000);

    dispatch_completion(
        &request("s-fb-both", "resp-1", PROVIDER, vec![user]),
        deliver_to(&sink),
    )
    .await
    .unwrap();
    wait_for("primary and fallback attempts", || {
        requests.lock().unwrap().len() >= 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    assert_eq!(requests.lock().unwrap().len(), 2);
    assert!(sink.responses.lock().unwrap().is_empty());
}
