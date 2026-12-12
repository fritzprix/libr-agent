//! One streaming chat call, with the GUI's retry policy.

use crate::error::{ErrorKind, LlmError};
use crate::provider::ChatProvider;
use crate::stream::LineBuffer;
use crate::types::{ChatRequest, CompletedChat, EffortFallback, StreamDelta, UsageDetails};
use futures::StreamExt;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};
use std::time::{Duration, Instant};

/// Long generations are normal; this only bounds a stream that went silent.
const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// A `reqwest` client builder with the system-proxy configuration applied.
/// Shared with the model-list client (`crate::models::list_http_client`) so
/// the two can never differ in how they reach the network.
pub(crate) fn proxied_client_builder() -> Result<reqwest::ClientBuilder, String> {
    http_proxy::configure_client_builder(reqwest::Client::builder()).map_err(|e| e.to_string())
}

/// One client for every call, so connections to a provider are reused.
static HTTP_CLIENT: LazyLock<Result<reqwest::Client, String>> = LazyLock::new(|| {
    proxied_client_builder()?
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_IDLE_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())
});

/// `(base URL, model, configured effort)` triples whose server rejected the
/// configured effort, mapped to the level the retry applied (#3256, #3275):
/// `Some(level)` means that level is sent from the first attempt, `None`
/// means the parameter is dropped and the server answers with its model
/// default. Process memory only: a restart sends the configured effort
/// again, and changing the effort setting is a different triple.
type EffortFallbacks = RwLock<HashMap<(String, String, String), Option<String>>>;

static EFFORT_FALLBACKS: LazyLock<EffortFallbacks> = LazyLock::new(|| RwLock::new(HashMap::new()));

/// How often a failed call is tried again before the response starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Retries after the first attempt.
    pub max_retries: u32,
    /// Wait before the first retry; it doubles for each one after.
    pub base_delay: Duration,
}

impl RetryPolicy {
    pub const NONE: Self = Self {
        max_retries: 0,
        base_delay: Duration::ZERO,
    };

    fn delay_before_retry(&self, retry_index: u32) -> Duration {
        let factor = 1u32.checked_shl(retry_index).unwrap_or(u32::MAX);
        self.base_delay.saturating_mul(factor)
    }
}

/// One automatic retry that is about to run after a failed call (#3398).
///
/// The UI shows a neutral "reconnecting" line while the client retries a
/// failed call on its own. `attempt` is 1-based; `delay` is the wait that
/// follows this notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryNotice {
    /// Which retry is about to run, 1-based.
    pub attempt: u32,
    /// How many retries the policy allows.
    pub max_retries: u32,
    /// How long the client waits before this retry.
    pub delay: Duration,
}

/// True when `base_url` is a loopback, private-network, or `.local` host.
///
/// Such servers get no retries: a retry repeats a slow local prefill and
/// competes for the same GPU. Same rule as the GUI (`llm-host-policy.ts`).
fn is_self_hosted(base_url: &str) -> bool {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let Ok(url) = reqwest::Url::parse(&with_scheme) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_lowercase();
    if matches!(
        host.as_str(),
        "localhost" | "127.0.0.1" | "::1" | "0.0.0.0" | "host.docker.internal"
    ) || host.ends_with(".local")
    {
        return true;
    }
    let Ok(ip) = host.parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    ip.is_private()
}

/// The kind and code of a transport failure. A request timeout is its own
/// kind (#3394), so the UI can tell "the provider did not answer in time"
/// apart from "the connection broke".
fn transport_error_kind(is_timeout: bool) -> (ErrorKind, &'static str) {
    if is_timeout {
        (ErrorKind::Timeout, "RUST_EXECUTOR_TIMEOUT")
    } else {
        (ErrorKind::Network, "RUST_EXECUTOR_NETWORK")
    }
}

/// The transport error for a `reqwest::Error`, keeping `prefix` on the
/// message. `without_url`: a base URL can carry credentials in its query.
fn transport_error(error: reqwest::Error, prefix: &str) -> LlmError {
    let (kind, code) = transport_error_kind(error.is_timeout());
    LlmError::new(kind, code, format!("{prefix}{}", error.without_url()))
}

/// Sends `body` to `url` once and returns the response if it is a success.
async fn send(
    client: &reqwest::Client,
    provider: &dyn ChatProvider,
    url: &str,
    body: &Value,
) -> Result<reqwest::Response, LlmError> {
    let mut request = client
        .post(url)
        .header("accept", "text/event-stream")
        .json(body);
    for (name, value) in provider.extra_headers() {
        request = request.header(*name, *value);
    }
    if let Some(api_key) = provider
        .endpoint()
        .api_key
        .as_deref()
        .filter(|key| !key.is_empty())
    {
        let (name, value) = provider.auth_header(api_key);
        request = request.header(name, value);
    }

    let response = request
        .send()
        .await
        .map_err(|e| transport_error(e, "Could not reach the LLM provider: "))?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let text = response.text().await.unwrap_or_default();
    Err(provider.http_error(status.as_u16(), &text))
}

/// [`send`], tried again under `retry` while the error is retryable.
///
/// `on_retry` runs just before each retry's delay, so the UI can show a
/// neutral "reconnecting" line while the client retries on its own (#3398).
async fn send_with_retries(
    client: &reqwest::Client,
    provider: &dyn ChatProvider,
    url: &str,
    body: &Value,
    retry: RetryPolicy,
    on_retry: &mut (impl FnMut(RetryNotice) + Send),
) -> Result<reqwest::Response, LlmError> {
    let mut retries_done = 0;
    loop {
        match send(client, provider, url, body).await {
            Ok(response) => return Ok(response),
            Err(error) if error.is_retryable() && retries_done < retry.max_retries => {
                let delay = retry.delay_before_retry(retries_done);
                retries_done += 1;
                log::warn!(
                    "LLM call failed ({}); retry {retries_done}/{} after {delay:?}",
                    error.message,
                    retry.max_retries
                );
                on_retry(RetryNotice {
                    attempt: retries_done,
                    max_retries: retry.max_retries,
                    delay,
                });
                tokio::time::sleep(delay).await;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Run `request` on `provider` and read the streamed answer to its end.
///
/// A call that fails before the response starts is tried again under `retry`
/// when [`LlmError::is_retryable`] says it may help; self-hosted endpoints are
/// never retried. A stream that breaks after it started is not retried.
pub async fn complete(
    provider: &dyn ChatProvider,
    request: &ChatRequest,
    retry: RetryPolicy,
) -> Result<CompletedChat, LlmError> {
    complete_with_deltas(provider, request, retry, |_| {}).await
}

/// [`complete`], calling `on_delta` for each increment as the stream arrives.
///
/// Deltas come in stream order, each as soon as its line is read; the returned
/// [`CompletedChat`] is the same one [`complete`] gives. A delta is only ever
/// sent for a response that started, so a call that is retried reports none
/// of the failed attempts. `on_delta` runs on the reading task and must not
/// block.
/// No retry is reported; use [`complete_with_observer`] to watch the
/// client's automatic retries (#3398).
pub async fn complete_with_deltas(
    provider: &dyn ChatProvider,
    request: &ChatRequest,
    retry: RetryPolicy,
    on_delta: impl FnMut(StreamDelta) + Send,
) -> Result<CompletedChat, LlmError> {
    complete_with_observer(provider, request, retry, on_delta, &mut |_| {}).await
}

/// [`complete_with_deltas`], also reporting each automatic retry through
/// `on_retry` just before its delay (#3398).
///
/// The GUI shows a neutral "reconnecting" line while `on_retry` fires, and
/// clears it when the answer starts or the turn ends. `on_retry` runs on the
/// calling task and must not block.
pub async fn complete_with_observer(
    provider: &dyn ChatProvider,
    request: &ChatRequest,
    retry: RetryPolicy,
    mut on_delta: impl FnMut(StreamDelta) + Send,
    on_retry: &mut (impl FnMut(RetryNotice) + Send),
) -> Result<CompletedChat, LlmError> {
    let client = HTTP_CLIENT.as_ref().map_err(|e| {
        LlmError::new(
            ErrorKind::Network,
            "RUST_EXECUTOR_CLIENT",
            format!("Failed to build the HTTP client: {e}"),
        )
    })?;
    let retry = if is_self_hosted(&provider.endpoint().base_url) {
        RetryPolicy::NONE
    } else {
        retry
    };
    let url = provider.request_url(&provider.model_id(&request.model));
    if let Err(e) = http_proxy::ensure_proxy_resolved(&url).await {
        log::warn!("system proxy pre-resolve failed for LLM URL: {e}");
    }
    let mut body = provider.build_body(request);
    // A server that rejected this effort before gets the level its retry
    // proved to work from the first attempt (#3256, #3275).
    let configured_level = body
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .map(str::to_string);
    let fallback_key = (
        provider.endpoint().base_url.clone(),
        request.model.clone(),
        format!("{:?}", request.thinking_effort),
    );
    if configured_level.is_some() {
        let known = EFFORT_FALLBACKS
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&fallback_key)
            .cloned();
        if let Some(applied) = known {
            match applied {
                Some(level) => body["reasoning_effort"] = json!(level),
                None => {
                    if let Some(object) = body.as_object_mut() {
                        object.remove("reasoning_effort");
                    }
                }
            }
        }
    }
    // Request start is taken before send_with_retries so TTFT includes any retry backoff.
    let mut request_start = Instant::now();
    let mut effort_notice: Option<EffortFallback> = None;
    let response = match send_with_retries(client, provider, &url, &body, retry, on_retry).await {
        Ok(response) => response,
        // A provider may know a change to the body that fixes the error; the
        // fix is sent once, whatever `retry` says. `xhigh` and `max` first
        // retry as `high`, and a rejected `high` drops the parameter, so the
        // ladder walks at most two steps (#3256, #3275).
        Err(error) => {
            let mut sent = body;
            // `latest` drives the ladder; `error` is shown when the ladder is
            // exhausted, because it explains the first rejection (#3256).
            let mut latest = error.clone();
            let mut fixed_response = None;
            while fixed_response.is_none() {
                let Some(fixed) = provider.body_after_error(&sent, &latest) else {
                    break;
                };
                request_start = Instant::now();
                match send_with_retries(client, provider, &url, &fixed, retry, on_retry).await {
                    Ok(response) => {
                        fixed_response = Some(response);
                        sent = fixed;
                    }
                    // The server rejected the fixed body too. If another fix
                    // exists, walk the ladder.
                    Err(rejected) => {
                        sent = fixed;
                        latest = rejected;
                    }
                }
            }
            match fixed_response {
                Some(response) => {
                    // The ladder changed the effort the first body sent:
                    // remember the level that worked, and notice it only once.
                    let applied = sent
                        .get("reasoning_effort")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let newly = EFFORT_FALLBACKS
                        .write()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .insert(fallback_key, applied.clone())
                        .is_none();
                    if let (true, Some(level)) = (newly, configured_level) {
                        effort_notice = Some(EffortFallback {
                            sent: level,
                            applied,
                        });
                    }
                    response
                }
                None => return Err(error),
            }
        }
    };

    let stream_error =
        |message: String| LlmError::new(ErrorKind::Service, "RUST_EXECUTOR_STREAM", message);
    let mut lines = LineBuffer::default();
    let mut parser = provider.stream_parser();
    let mut bytes = response.bytes_stream();
    let mut first_token_at: Option<Instant> = None;
    let mut observe_and_emit = |delta: StreamDelta| {
        if first_token_at.is_none() && has_token_output(&delta) {
            first_token_at = Some(Instant::now());
        }
        on_delta(delta);
    };
    'read: while let Some(chunk) = bytes.next().await {
        let chunk = chunk.map_err(|e| transport_error(e, "The LLM stream was interrupted: "))?;
        for line in lines.push(&chunk) {
            let step = parser.push_line(&line).map_err(stream_error)?;
            step.deltas.into_iter().for_each(&mut observe_and_emit);
            if step.done {
                break 'read;
            }
        }
    }
    if let Some(rest) = lines.finish() {
        let step = parser.push_line(&rest).map_err(stream_error)?;
        step.deltas.into_iter().for_each(&mut observe_and_emit);
    }

    let finished_at = Instant::now();
    let mut chat = parser.finish();
    attach_timing(&mut chat, request_start, first_token_at, finished_at);
    chat.effort_fallback = effort_notice;
    Ok(chat)
}

fn has_token_output(delta: &StreamDelta) -> bool {
    delta.content.is_some() || delta.thinking.is_some() || !delta.tool_calls.is_empty()
}

fn attach_timing(
    chat: &mut CompletedChat,
    request_start: Instant,
    first_token_at: Option<Instant>,
    finished_at: Instant,
) {
    let Some(usage) = chat.usage.as_mut().filter(|u| u.completion_tokens > 0) else {
        return;
    };
    let details = usage.details.get_or_insert_with(UsageDetails::default);
    let total_ms = finished_at
        .saturating_duration_since(request_start)
        .as_secs_f64()
        * 1000.0;
    if let Some(first_token_at) = first_token_at {
        let ttft_ms = first_token_at
            .saturating_duration_since(request_start)
            .as_secs_f64()
            * 1000.0;
        let eval_ms = finished_at
            .saturating_duration_since(first_token_at)
            .as_secs_f64()
            * 1000.0;
        if details.eval_duration.is_none() {
            details.prompt_eval_duration.get_or_insert(ttft_ms);
            details.eval_duration = Some(eval_ms);
        }
        details.time_to_first_token.get_or_insert(ttft_ms);
    } else {
        details.eval_duration.get_or_insert(total_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{CustomOpenAi, Endpoint, Ollama, OpenRouter};
    use crate::types::ThinkingEffort;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use warp::Filter;

    /// What the mock server saw: request bodies and selected headers.
    #[derive(Default)]
    struct Seen {
        bodies: Mutex<Vec<Value>>,
        headers: Mutex<Vec<(Option<String>, Option<String>)>>,
        calls: AtomicUsize,
    }

    /// Serves POST /v1/chat/completions on a free loopback port. `reply` gets
    /// the 0-based call number.
    async fn serve(
        reply: impl Fn(usize) -> warp::http::Response<String> + Clone + Send + Sync + 'static,
    ) -> (Endpoint, Arc<Seen>) {
        let seen = Arc::new(Seen::default());
        let record = seen.clone();
        let route = warp::post()
            .and(warp::path!("v1" / "chat" / "completions"))
            .and(warp::body::json())
            .and(warp::header::optional::<String>("authorization"))
            .and(warp::header::optional::<String>("x-title"))
            .map(
                move |body: Value, auth: Option<String>, title: Option<String>| {
                    record.bodies.lock().unwrap().push(body);
                    record.headers.lock().unwrap().push((auth, title));
                    reply(record.calls.fetch_add(1, Ordering::SeqCst))
                },
            );
        let (addr, server) = warp::serve(route).bind_ephemeral(([127, 0, 0, 1], 0));
        tokio::spawn(server);
        let endpoint = Endpoint {
            base_url: format!("http://{addr}/v1/"),
            api_key: Some("dummy-token-abcd".to_string()),
        };
        (endpoint, seen)
    }

    fn recorded(body: &'static str) -> warp::http::Response<String> {
        warp::http::Response::builder()
            .header("content-type", "text/event-stream")
            .body(body.to_string())
            .unwrap()
    }

    fn status(code: u16, body: &str) -> warp::http::Response<String> {
        warp::http::Response::builder()
            .status(code)
            .body(body.to_string())
            .unwrap()
    }

    fn request() -> ChatRequest {
        ChatRequest {
            model: "m".to_string(),
            ..ChatRequest::default()
        }
    }

    const QUICK_RETRY: RetryPolicy = RetryPolicy {
        max_retries: 2,
        base_delay: Duration::from_millis(1),
    };

    #[tokio::test]
    async fn a_recorded_tool_call_stream_is_read_to_the_end_with_the_bearer_token() {
        let (endpoint, seen) =
            serve(|_| recorded(include_str!("../tests/fixtures/openai_tool_calls.sse"))).await;
        let provider = CustomOpenAi { endpoint };

        let chat = complete(&provider, &request(), RetryPolicy::NONE)
            .await
            .expect("completion succeeds");

        assert_eq!(chat.tool_calls.len(), 2);
        assert_eq!(chat.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(chat.usage.unwrap().prompt_tokens, 2_048);
        assert_eq!(seen.bodies.lock().unwrap()[0]["stream"], true);
        assert_eq!(
            seen.headers.lock().unwrap()[0].0.as_deref(),
            Some("Bearer dummy-token-abcd")
        );
    }

    /// Runs both calls against one recording; returns what each produced.
    async fn streamed_and_plain(
        recording: &'static str,
    ) -> (CompletedChat, Vec<StreamDelta>, CompletedChat) {
        let (endpoint, _) = serve(move |_| recorded(recording)).await;
        let provider = CustomOpenAi { endpoint };
        let mut deltas = Vec::new();
        let streamed =
            complete_with_deltas(&provider, &request(), RetryPolicy::NONE, |d| deltas.push(d))
                .await
                .expect("streamed completion succeeds");
        let plain = complete(&provider, &request(), RetryPolicy::NONE)
            .await
            .expect("plain completion succeeds");
        (streamed, deltas, plain)
    }

    fn strip_timings(mut chat: CompletedChat) -> CompletedChat {
        if let Some(usage) = chat.usage.as_mut() {
            if let Some(details) = usage.details.as_mut() {
                details.eval_duration = None;
                details.prompt_eval_duration = None;
                details.time_to_first_token = None;
                if *details == UsageDetails::default() {
                    usage.details = None;
                }
            }
        }
        chat
    }

    #[tokio::test]
    async fn streamed_text_arrives_in_order_and_the_final_answer_equals_the_plain_call() {
        let (streamed, deltas, plain) =
            streamed_and_plain(include_str!("../tests/fixtures/vllm_reasoning.sse")).await;

        let streamed_details = streamed
            .usage
            .as_ref()
            .and_then(|u| u.details.as_ref())
            .unwrap();
        assert!(streamed_details.eval_duration.is_some_and(|ms| ms > 0.0));
        assert!(streamed_details.prompt_eval_duration.is_some());
        assert!(streamed_details.time_to_first_token.is_some());

        let plain = strip_timings(plain);
        let streamed = strip_timings(streamed);
        assert_eq!(streamed, plain);
        let pieces: Vec<&str> = deltas.iter().filter_map(|d| d.content.as_deref()).collect();
        assert_eq!(pieces.concat(), plain.content);
        let thinking: String = deltas
            .iter()
            .filter_map(|d| d.thinking.as_deref())
            .collect();
        assert_eq!(thinking, plain.thinking);
        // Reasoning comes before the answer, and the finish comes last.
        let last_thinking = deltas.iter().rposition(|d| d.thinking.is_some()).unwrap();
        let first_content = deltas.iter().position(|d| d.content.is_some()).unwrap();
        assert!(last_thinking < first_content);
        let finish = deltas
            .iter()
            .position(|d| d.finish_reason.is_some())
            .unwrap();
        assert!(finish >= deltas.iter().rposition(|d| d.content.is_some()).unwrap());
        assert_eq!(deltas[finish].finish_reason, plain.finish_reason);
    }

    #[tokio::test]
    async fn streamed_tool_calls_add_up_to_the_plain_calls() {
        let (streamed, deltas, plain) =
            streamed_and_plain(include_str!("../tests/fixtures/openai_tool_calls.sse")).await;

        let streamed_details = streamed
            .usage
            .as_ref()
            .and_then(|u| u.details.as_ref())
            .unwrap();
        assert!(streamed_details.eval_duration.is_some_and(|ms| ms > 0.0));

        let plain = strip_timings(plain);
        let streamed = strip_timings(streamed);
        assert_eq!(streamed, plain);
        assert_eq!(plain.tool_calls.len(), 2);
        for (index, call) in plain.tool_calls.iter().enumerate() {
            let arguments: String = deltas
                .iter()
                .flat_map(|d| &d.tool_calls)
                .filter(|fragment| fragment.index == index as u64)
                .map(|fragment| fragment.function.arguments.as_str())
                .collect();
            assert_eq!(arguments, call.function.arguments);
        }
    }

    #[test]
    fn attach_timing_skips_zero_completion_tokens_and_preserves_provider_eval_duration() {
        let start = Instant::now();
        let first = start + Duration::from_millis(50);
        let end = first + Duration::from_millis(200);

        let mut zero_completion = CompletedChat {
            usage: Some(crate::types::Usage {
                prompt_tokens: 10,
                completion_tokens: 0,
                total_tokens: 10,
                ..Default::default()
            }),
            ..Default::default()
        };
        attach_timing(&mut zero_completion, start, Some(first), end);
        assert!(zero_completion.usage.unwrap().details.is_none());

        let mut provider_timed = CompletedChat {
            usage: Some(crate::types::Usage {
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                details: Some(UsageDetails {
                    eval_duration: Some(999.0),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        attach_timing(&mut provider_timed, start, Some(first), end);
        let details = provider_timed.usage.unwrap().details.unwrap();
        assert_eq!(details.eval_duration, Some(999.0));
        assert_eq!(details.time_to_first_token, Some(50.0));
    }

    #[tokio::test]
    async fn provider_headers_are_sent() {
        let (endpoint, seen) =
            serve(|_| recorded(include_str!("../tests/fixtures/openai_text.sse"))).await;
        let provider = OpenRouter { endpoint };

        complete(&provider, &request(), RetryPolicy::NONE)
            .await
            .expect("completion succeeds");

        assert_eq!(
            seen.headers.lock().unwrap()[0].1.as_deref(),
            Some("LibrAgent")
        );
    }

    #[tokio::test]
    async fn http_errors_are_classified_and_keep_the_provider_message() {
        let (endpoint, _) =
            serve(|_| status(401, r#"{"error":{"message":"Incorrect API key provided"}}"#)).await;
        let provider = CustomOpenAi { endpoint };

        let error = complete(&provider, &request(), RetryPolicy::NONE)
            .await
            .unwrap_err();

        assert_eq!(error.kind, ErrorKind::Authentication);
        assert!(error.message.contains("HTTP 401"));
        assert!(error.message.contains("Incorrect API key"));
    }

    /// The retry loop alone: `complete` turns retries off for the loopback mock.
    async fn complete_with_retries(
        provider: &dyn ChatProvider,
        retry: RetryPolicy,
        on_retry: &mut (impl FnMut(RetryNotice) + Send),
    ) -> Result<reqwest::Response, LlmError> {
        let client = HTTP_CLIENT.as_ref().unwrap();
        let url = provider.request_url("m");
        send_with_retries(
            client,
            provider,
            &url,
            &provider.build_body(&request()),
            retry,
            on_retry,
        )
        .await
    }

    #[tokio::test]
    async fn a_server_error_is_retried_until_it_succeeds() {
        let (endpoint, seen) = serve(|call| match call {
            0 => status(503, "overloaded"),
            _ => recorded(include_str!("../tests/fixtures/openai_text.sse")),
        })
        .await;
        let provider = CustomOpenAi { endpoint };

        let response = complete_with_retries(&provider, QUICK_RETRY, &mut |_| {}).await;

        assert!(response.unwrap().status().is_success());
        assert_eq!(seen.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_retried_call_reports_one_notice_with_the_attempt_and_the_delay() {
        let (endpoint, seen) = serve(|call| match call {
            0 => status(503, "overloaded"),
            _ => recorded(include_str!("../tests/fixtures/openai_text.sse")),
        })
        .await;
        let provider = CustomOpenAi { endpoint };
        let notices = Arc::new(Mutex::new(Vec::new()));
        let collected = notices.clone();
        let policy = RetryPolicy {
            max_retries: 1,
            base_delay: Duration::from_millis(1),
        };

        let response = complete_with_retries(&provider, policy, &mut |notice| {
            collected.lock().unwrap().push(notice);
        })
        .await;

        assert!(response.unwrap().status().is_success());
        assert_eq!(seen.calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            *notices.lock().unwrap(),
            vec![RetryNotice {
                attempt: 1,
                max_retries: 1,
                delay: Duration::from_millis(1),
            }]
        );
    }

    #[tokio::test]
    async fn a_call_that_succeeds_on_the_first_try_notices_no_retry() {
        let (endpoint, _seen) =
            serve(|_| recorded(include_str!("../tests/fixtures/openai_text.sse"))).await;
        let provider = CustomOpenAi { endpoint };
        let notices = Arc::new(Mutex::new(Vec::new()));
        let collected = notices.clone();
        let policy = RetryPolicy {
            max_retries: 1,
            base_delay: Duration::from_millis(1),
        };

        let chat = complete_with_observer(&provider, &request(), policy, |_| {}, &mut |notice| {
            collected.lock().unwrap().push(notice)
        })
        .await
        .unwrap();

        assert!(!chat.content.is_empty());
        assert!(notices.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn ollama_sends_again_without_the_effort_level_a_model_rejects() {
        let (mock, seen) = serve(|call| match call {
            0 => status(
                400,
                r#"{"error":{"message":"think value \"low\" is not supported for this model"}}"#,
            ),
            _ => recorded(include_str!("../tests/fixtures/ollama_v1_reasoning.sse")),
        })
        .await;
        // Ollama's Base URL is the server root; the provider adds `/v1`.
        let provider = Ollama {
            endpoint: Endpoint {
                base_url: mock.base_url.trim_end_matches("/v1/").to_string(),
                api_key: None,
            },
        };
        let request = ChatRequest {
            thinking_effort: ThinkingEffort::Low,
            ..request()
        };

        let chat = complete(&provider, &request, RetryPolicy::NONE)
            .await
            .expect("the second call succeeds");

        assert_eq!(chat.content, "2 + 2 = 4.");
        let bodies = seen.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0]["reasoning_effort"], "low");
        assert!(bodies[1].get("reasoning_effort").is_none());
        assert_eq!(bodies[1]["max_tokens"], 4096);
    }

    #[tokio::test]
    async fn a_rejected_effort_level_is_fixed_once_only() {
        let rejected =
            r#"{"error":{"message":"think value \"low\" is not supported for this model"}}"#;
        let (mock, seen) = serve(move |_| status(400, rejected)).await;
        let provider = Ollama {
            endpoint: Endpoint {
                base_url: mock.base_url.trim_end_matches("/v1/").to_string(),
                api_key: None,
            },
        };
        let request = ChatRequest {
            thinking_effort: ThinkingEffort::Low,
            ..request()
        };

        let error = complete(&provider, &request, RetryPolicy::NONE)
            .await
            .unwrap_err();

        assert!(error.message.contains("HTTP 400"));
        assert_eq!(seen.calls.load(Ordering::SeqCst), 2);
    }

    /// OpenAI shape A: `code` `unsupported_value`, `param` `reasoning.effort`.
    const SHAPE_A: &str = r#"{"error":{"message":"Unsupported value: 'medium' is not supported with the 'o1' model. Supported values are: 'low', 'medium', 'high', 'xhigh', and 'max'.","type":"invalid_request_error","param":"reasoning.effort","code":"unsupported_value"}}"#;
    /// llama.cpp shape B: fixed-prefix message, integer `code`, no `param`.
    const SHAPE_B: &str = r#"{"error":{"message":"reasoning_effort \"medium\" is not supported by the chat template, supported levels: none, low","type":"invalid_request_error","code":400}}"#;

    fn effort_request(effort: ThinkingEffort) -> ChatRequest {
        ChatRequest {
            model: "m".to_string(),
            thinking_effort: effort,
            ..ChatRequest::default()
        }
    }

    #[tokio::test]
    async fn an_openai_effort_rejection_retries_once_without_the_parameter() {
        let (endpoint, seen) = serve(|call| match call {
            0 => status(400, SHAPE_A),
            _ => recorded(include_str!("../tests/fixtures/openai_text.sse")),
        })
        .await;
        let provider = CustomOpenAi { endpoint };

        let chat = complete(
            &provider,
            &effort_request(ThinkingEffort::Medium),
            RetryPolicy::NONE,
        )
        .await
        .expect("the retry without the effort succeeds");

        let bodies = seen.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2, "one retry only");
        assert_eq!(bodies[0]["reasoning_effort"], "medium");
        let mut expected = bodies[0].clone();
        expected.as_object_mut().unwrap().remove("reasoning_effort");
        assert_eq!(bodies[1], expected, "the retry changes the effort only");
        assert_eq!(
            chat.effort_fallback,
            Some(EffortFallback {
                sent: "medium".to_string(),
                applied: None,
            })
        );
    }

    #[tokio::test]
    async fn a_llama_cpp_effort_rejection_retries_once_without_the_parameter() {
        let (endpoint, seen) = serve(|call| match call {
            0 => status(400, SHAPE_B),
            _ => recorded(include_str!("../tests/fixtures/openai_text.sse")),
        })
        .await;
        let provider = CustomOpenAi { endpoint };

        let chat = complete(
            &provider,
            &effort_request(ThinkingEffort::Medium),
            RetryPolicy::NONE,
        )
        .await
        .expect("the retry without the effort succeeds");

        let bodies = seen.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2, "one retry only");
        assert_eq!(bodies[0]["reasoning_effort"], "medium");
        assert!(bodies[1].get("reasoning_effort").is_none());
        assert_eq!(
            chat.effort_fallback,
            Some(EffortFallback {
                sent: "medium".to_string(),
                applied: None,
            })
        );
    }

    /// #3275: a rejected `xhigh` first retries as `high`, not as no parameter.
    #[tokio::test]
    async fn a_rejected_xhigh_retries_once_as_high() {
        let (endpoint, seen) = serve(|call| match call {
            0 => status(400, SHAPE_A),
            _ => recorded(include_str!("../tests/fixtures/openai_text.sse")),
        })
        .await;
        let provider = CustomOpenAi { endpoint };

        let chat = complete(
            &provider,
            &effort_request(ThinkingEffort::Xhigh),
            RetryPolicy::NONE,
        )
        .await
        .expect("the retry as high succeeds");

        let bodies = seen.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2, "one retry only");
        assert_eq!(bodies[0]["reasoning_effort"], "xhigh");
        assert_eq!(bodies[1]["reasoning_effort"], "high");
        assert_eq!(
            chat.effort_fallback,
            Some(EffortFallback {
                sent: "xhigh".to_string(),
                applied: Some("high".to_string()),
            })
        );
    }

    /// #3275: when `max` and the `high` retry are both rejected, the final
    /// attempt drops the parameter; each step is sent at most once.
    #[tokio::test]
    async fn a_rejected_max_walks_the_ladder_to_no_parameter() {
        let (endpoint, seen) = serve(|call| match call {
            0 | 1 => status(400, SHAPE_A),
            _ => recorded(include_str!("../tests/fixtures/openai_text.sse")),
        })
        .await;
        let provider = CustomOpenAi { endpoint };

        let chat = complete(
            &provider,
            &effort_request(ThinkingEffort::Max),
            RetryPolicy::NONE,
        )
        .await
        .expect("the final attempt without the parameter succeeds");

        let bodies = seen.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 3, "max, high, then no parameter");
        assert_eq!(bodies[0]["reasoning_effort"], "max");
        assert_eq!(bodies[1]["reasoning_effort"], "high");
        assert!(bodies[2].get("reasoning_effort").is_none());
        assert_eq!(
            chat.effort_fallback,
            Some(EffortFallback {
                sent: "max".to_string(),
                applied: None,
            })
        );
    }

    /// #3275: the level a ladder proved to work is sent from the first
    /// attempt of later requests; the notice fires only once.
    #[tokio::test]
    async fn the_level_a_retry_proved_works_is_used_from_the_first_attempt() {
        let (endpoint, seen) = serve(|call| match call {
            0 => status(400, SHAPE_A),
            _ => recorded(include_str!("../tests/fixtures/openai_text.sse")),
        })
        .await;
        let provider = CustomOpenAi { endpoint };

        complete(
            &provider,
            &effort_request(ThinkingEffort::Xhigh),
            RetryPolicy::NONE,
        )
        .await
        .expect("the first call succeeds on the high retry");
        let repeated = complete(
            &provider,
            &effort_request(ThinkingEffort::Xhigh),
            RetryPolicy::NONE,
        )
        .await
        .expect("the later call succeeds on the first attempt");

        let bodies = seen.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 3, "calls: reject, high retry, remembered");
        assert_eq!(
            bodies[2]["reasoning_effort"], "high",
            "the later request starts at the level that worked"
        );
        assert_eq!(repeated.effort_fallback, None, "the notice fires only once");
    }

    #[tokio::test]
    async fn other_400_shapes_never_trigger_the_effort_retry() {
        for body in [
            // Mentions the parameter but matches neither shape.
            r#"{"error":{"message":"reasoning_effort is not supported","type":"invalid_request_error","code":400}}"#,
            // Contains the llama.cpp phrase but not the fixed prefix.
            r#"{"error":{"message":"levels: reasoning_effort \"medium\" is not supported by the chat template","type":"invalid_request_error","code":400}}"#,
            // Shape A code with an unrelated param.
            r#"{"error":{"message":"bad temperature","type":"invalid_request_error","param":"temperature","code":"unsupported_value"}}"#,
        ] {
            let (endpoint, seen) = serve(move |_| status(400, body)).await;
            let provider = CustomOpenAi { endpoint };

            let error = complete(
                &provider,
                &effort_request(ThinkingEffort::Medium),
                RetryPolicy::NONE,
            )
            .await
            .expect_err("the 400 passes through");

            assert!(error.message.contains("HTTP 400"));
            assert_eq!(seen.calls.load(Ordering::SeqCst), 1, "no retry for {body}");
        }
    }

    #[tokio::test]
    async fn a_rejected_effort_is_omitted_from_later_requests_of_the_same_effort() {
        let (endpoint, seen) = serve(|call| match call {
            0 => status(400, SHAPE_A),
            _ => recorded(include_str!("../tests/fixtures/openai_text.sse")),
        })
        .await;
        let provider = CustomOpenAi { endpoint };

        complete(
            &provider,
            &effort_request(ThinkingEffort::Medium),
            RetryPolicy::NONE,
        )
        .await
        .expect("the first call succeeds on retry");
        let repeated = complete(
            &provider,
            &effort_request(ThinkingEffort::Medium),
            RetryPolicy::NONE,
        )
        .await
        .expect("the later call succeeds on the first attempt");
        let changed = complete(
            &provider,
            &effort_request(ThinkingEffort::High),
            RetryPolicy::NONE,
        )
        .await
        .expect("a changed effort setting is sent again");

        let bodies = seen.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 4, "calls: reject, retry, suppressed, changed");
        assert!(
            bodies[2].get("reasoning_effort").is_none(),
            "the later request starts without the effort"
        );
        assert_eq!(bodies[2]["model"], "m");
        assert_eq!(
            bodies[3]["reasoning_effort"], "high",
            "a changed setting is sent"
        );
        assert_eq!(repeated.effort_fallback, None, "the notice fires only once");
        assert_eq!(changed.effort_fallback, None);
    }

    #[tokio::test]
    async fn a_failing_effort_retry_shows_the_original_error() {
        let (endpoint, seen) = serve(|call| match call {
            0 => status(400, SHAPE_A),
            _ => status(400, "second failure marker"),
        })
        .await;
        let provider = CustomOpenAi { endpoint };

        let error = complete(
            &provider,
            &effort_request(ThinkingEffort::Medium),
            RetryPolicy::NONE,
        )
        .await
        .expect_err("both attempts fail");

        assert!(
            error.message.contains("Unsupported value"),
            "the original rejection is shown: {}",
            error.message
        );
        assert!(!error.message.contains("second failure marker"));
        assert_eq!(seen.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_client_error_is_not_retried_and_retries_stop_at_the_limit() {
        let (endpoint, seen) = serve(|_| status(400, "bad request")).await;
        let provider = CustomOpenAi { endpoint };
        assert!(complete_with_retries(&provider, QUICK_RETRY, &mut |_| {})
            .await
            .is_err());
        assert_eq!(seen.calls.load(Ordering::SeqCst), 1);

        let (endpoint, seen) = serve(|_| status(500, "down")).await;
        let provider = CustomOpenAi { endpoint };
        let error = complete_with_retries(&provider, QUICK_RETRY, &mut |_| {})
            .await
            .unwrap_err();
        assert_eq!(error.status, Some(500));
        assert_eq!(seen.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_self_hosted_endpoint_is_never_retried() {
        let (endpoint, seen) = serve(|_| status(502, "provider exploded")).await;
        let provider = CustomOpenAi { endpoint };

        let error = complete(&provider, &request(), QUICK_RETRY)
            .await
            .unwrap_err();

        assert!(error.message.contains("HTTP 502"));
        assert_eq!(seen.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_self_hosted_call_never_notices_a_retry() {
        // The loopback mock is self-hosted, so the observer stays silent even
        // though the server fails (#3398): self-hosted endpoints get no
        // retries, so there is no retry to notice.
        let (endpoint, seen) = serve(|_| status(502, "provider exploded")).await;
        let provider = CustomOpenAi { endpoint };
        let notices = Arc::new(Mutex::new(Vec::new()));
        let collected = notices.clone();

        let error =
            complete_with_observer(&provider, &request(), QUICK_RETRY, |_| {}, &mut |notice| {
                collected.lock().unwrap().push(notice)
            })
            .await
            .unwrap_err();

        assert!(error.message.contains("HTTP 502"));
        assert_eq!(seen.calls.load(Ordering::SeqCst), 1);
        assert!(notices.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_unreachable_endpoint_is_a_network_error() {
        // Bind then drop, so the port is closed.
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let provider = CustomOpenAi {
            endpoint: Endpoint {
                base_url: format!("http://127.0.0.1:{port}/v1"),
                api_key: None,
            },
        };

        let error = complete(&provider, &request(), QUICK_RETRY)
            .await
            .unwrap_err();

        assert_eq!(error.kind, ErrorKind::Network);
        assert!(error.is_retryable());
    }

    #[test]
    fn retry_delays_double() {
        let policy = RetryPolicy {
            max_retries: 5,
            base_delay: Duration::from_secs(1),
        };
        assert_eq!(policy.delay_before_retry(0), Duration::from_secs(1));
        assert_eq!(policy.delay_before_retry(3), Duration::from_secs(8));
        // No overflow, however many retries.
        assert!(policy.delay_before_retry(40) >= Duration::from_secs(1 << 20));
    }

    /// #3394: a request timeout is its own kind and code; every other
    /// transport failure stays a network error.
    #[test]
    fn transport_errors_split_on_timeout() {
        assert_eq!(
            transport_error_kind(true),
            (ErrorKind::Timeout, "RUST_EXECUTOR_TIMEOUT")
        );
        assert_eq!(
            transport_error_kind(false),
            (ErrorKind::Network, "RUST_EXECUTOR_NETWORK")
        );
    }

    #[test]
    fn self_hosted_hosts_are_recognised() {
        for url in [
            "http://localhost:11434",
            "http://127.0.0.1:8000/v1",
            "http://[::1]:8000",
            "http://host.docker.internal:1234/v1",
            "http://gpu-box.local/v1",
            "http://10.0.0.5:8000",
            "http://192.168.1.20/v1",
            "http://172.20.3.4/v1",
            "127.0.0.1:11434",
        ] {
            assert!(is_self_hosted(url), "{url}");
        }
        for url in [
            "https://api.openai.com/v1",
            "https://openrouter.ai/api/v1",
            "http://172.32.0.1/v1",
            "",
            "not a url at all",
        ] {
            assert!(!is_self_hosted(url), "{url}");
        }
    }
}
