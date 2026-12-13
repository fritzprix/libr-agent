use super::config::ExecutorConfig;
use super::convert::{self, GenerationOptions};
use super::events::{
    effort_omitted_event, fallback_notice_event, retrying_event, stream_delta_event,
    stream_reset_event, ResponseSink,
};
use super::media_assist_fallback::{
    messages_have_multimodal_parts, prepare_messages_for_media_assist_retry,
    remember_strip_for_route, should_attempt_media_assist_fallback, should_strip_for_route,
};
use super::media_hydration::{cap_media_items_for_compaction, hydrate_messages_media};
use super::settings::{
    chat_is_empty, generation_settings, provider_for, read_fallback_model, runtime_error,
    GenerationSettings,
};
use crate::agent::llm::types::{
    AgentRuntimeError, AgentRuntimeErrorType, CompactRequest, CompletionRequest,
};
use crate::agent::session_manager::CompactStreamMeta;
use crate::mcp::types::{MCPContent, MCPTool};
use crate::models::chat::Message;
use llm_client::{CompletedChat, RetryPolicy, ThinkingEffort};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::agent::concurrency::ConcurrencyGate;
use crate::agent::events::{AgentEvent, AgentEventDispatcher};
use std::sync::Arc;

/// The assistant message the agent loop expects back for `request`.
pub(super) fn assistant_message(request: &CompletionRequest, chat: CompletedChat) -> Message {
    let now = chrono::Utc::now().timestamp_millis();
    let prompt_tokens = chat
        .usage
        .as_ref()
        .and_then(|usage| i64::try_from(usage.prompt_tokens).ok());
    let usage = chat
        .usage
        .as_ref()
        .and_then(|usage| serde_json::to_value(usage).ok());
    Message {
        id: request.response_message_id.clone(),
        session_id: request.session_id.clone(),
        role: "assistant".to_string(),
        content: if chat.content.is_empty() {
            Vec::new()
        } else {
            vec![MCPContent::Text { text: chat.content }]
        },
        tool_calls: (!chat.tool_calls.is_empty()).then_some(chat.tool_calls),
        tool_call_id: None,
        is_streaming: Some(false),
        thinking: (!chat.thinking.is_empty()).then_some(chat.thinking),
        thinking_signature: chat.thinking_signature,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage,
        prompt_tokens,
        created_at: now,
        updated_at: now,
        source: None,
        error: None,
        metadata: None,
    }
}

/// The provider this retry policy applies to (#3089).
fn is_gemini(provider: &str) -> bool {
    provider == "gemini"
}

/// The lowercased finish reason `llm-client` reports for Gemini's
/// `MALFORMED_FUNCTION_CALL` (see `finish_reason_of` in `llm-client`).
fn is_malformed_function_call(finish_reason: Option<&str>) -> bool {
    finish_reason == Some("malformed_function_call")
}

/// The error the session settles with when a Gemini turn still ends in a
/// malformed function call after the one tool-less retry (#3089).
fn malformed_function_call_error() -> Box<AgentRuntimeError> {
    Box::new(
        AgentRuntimeError::new(
            AgentRuntimeErrorType::MalformedFunctionCall,
            "Gemini returned a malformed function call even after retrying without tools."
                .to_string(),
        )
        .with_code("MALFORMED_FUNCTION_CALL"),
    )
}

/// Strips media before the first call when this route already rejected media
/// (#3090). `context` names the caller in the log line.
async fn strip_media_for_known_route(
    provider_id: &str,
    model: &str,
    messages: &[Message],
    session_id: &str,
    context: &str,
) -> Vec<Message> {
    if !(should_strip_for_route(provider_id, model) && messages_have_multimodal_parts(messages)) {
        return messages.to_vec();
    }
    let (prepared, used_plugin) =
        prepare_messages_for_media_assist_retry(messages, session_id).await;
    log::info!(
        "Rust LLM executor: media-assist pre-strip for remembered route {provider_id}:{model}{context} (used_plugin={used_plugin})"
    );
    prepared
}

/// Strips media after this route rejected it, and remembers the route so the
/// next turn strips first (#3090). The caller retries exactly once.
async fn strip_media_after_rejection(
    provider_id: &str,
    model: &str,
    messages: &[Message],
    session_id: &str,
    context: &str,
) -> Vec<Message> {
    let (prepared, used_plugin) =
        prepare_messages_for_media_assist_retry(messages, session_id).await;
    remember_strip_for_route(provider_id, model);
    log::warn!(
        "Rust LLM executor: media-assist fallback for {provider_id}:{model}{context} (used_plugin={used_plugin}); retrying once"
    );
    prepared
}

/// One provider call for `request`: stream it live, and settle it.
///
/// `provider_id` is the provider actually answering, so the #3089 retry
/// applies to the individual call — a Gemini fallback behind another
/// provider gets its own retry, and a non-Gemini answer is never retried.
#[allow(clippy::too_many_arguments)] // 7-arg shape from #2804 plus the #2796 streaming sink
async fn complete_once(
    provider_id: &str,
    model: &str,
    request: &CompletionRequest,
    config: &ExecutorConfig,
    sink: &dyn ResponseSink,
    options: GenerationOptions,
    retry: RetryPolicy,
    max_tokens: Option<u32>,
    tools: &[MCPTool],
) -> Result<CompletedChat, Box<AgentRuntimeError>> {
    let provider = provider_for(provider_id, config).await?;
    let mut active_messages = strip_media_for_known_route(
        provider_id,
        model,
        &request.messages,
        &request.session_id,
        "",
    )
    .await;
    active_messages = hydrate_messages_media(&active_messages, &request.session_id).await;

    let build_chat_request = |messages: &[Message]| {
        convert::chat_request(
            model,
            request.system_prompt.as_deref(),
            messages,
            tools,
            max_tokens,
            options,
        )
    };
    let mut chat_request = build_chat_request(&active_messages);
    let has_yielded = AtomicBool::new(false);
    // Each delta goes out as it is read, so a listener shows the turn live.
    // `has_yielded` gates the media-assist retry (#3090): once deltas are on
    // screen a retry would duplicate the turn, so only a clean failure may
    // retry with a text-only transcript.
    let emit = |delta| {
        has_yielded.store(true, Ordering::Relaxed);
        sink.llm_stream_delta(stream_delta_event(request, delta));
    };
    let mut chat = match llm_client::complete_with_observer(
        provider.as_ref(),
        &chat_request,
        retry,
        &emit,
        // The client retries the failed call on its own: show a neutral
        // "reconnecting" line while each retry waits (#3398).
        &mut |notice| sink.llm_retrying(retrying_event(request, notice)),
    )
    .await
    {
        Ok(chat) => chat,
        Err(error)
            if !has_yielded.load(Ordering::Relaxed)
                && should_attempt_media_assist_fallback(&error, &active_messages) =>
        {
            active_messages = strip_media_after_rejection(
                provider_id,
                model,
                &active_messages,
                &request.session_id,
                "",
            )
            .await;
            chat_request = build_chat_request(&active_messages);
            llm_client::complete_with_deltas(
                provider.as_ref(),
                &chat_request,
                RetryPolicy::NONE,
                &emit,
            )
            .await
            .map_err(runtime_error)?
        }
        Err(error) => return Err(runtime_error(error)),
    };

    // The finish reason is checked before the empty-response guard: a
    // malformed turn often carries no content at all (#3089).
    let mut no_tools_request: Option<llm_client::ChatRequest> = None;
    if is_gemini(provider_id) && is_malformed_function_call(chat.finish_reason.as_deref()) {
        if tools.is_empty() {
            // No tools offered: nothing can recover here.
            return Err(malformed_function_call_error());
        }
        log::warn!(
            "Rust LLM executor: {model} ended with MALFORMED_FUNCTION_CALL; retrying once without tools"
        );
        // The attempt streamed live deltas; withdraw its message before the
        // retry so the discarded text does not linger in the chat (#3089).
        sink.llm_stream_reset(stream_reset_event(request));
        let request = convert::chat_request(
            model,
            request.system_prompt.as_deref(),
            &active_messages,
            &[],
            max_tokens,
            options,
        );
        chat =
            llm_client::complete_with_deltas(provider.as_ref(), &request, RetryPolicy::NONE, &emit)
                .await
                .map_err(runtime_error)?;
        if is_malformed_function_call(chat.finish_reason.as_deref()) {
            // Never a second retry: the session settles with the error instead.
            return Err(malformed_function_call_error());
        }
        no_tools_request = Some(request);
    }
    if chat_is_empty(&chat) {
        // One more try: empty completions are often transient.
        let active_request = no_tools_request.as_ref().unwrap_or(&chat_request);
        chat = llm_client::complete_with_deltas(
            provider.as_ref(),
            active_request,
            RetryPolicy::NONE,
            &emit,
        )
        .await
        .map_err(runtime_error)?;
        if chat_is_empty(&chat) {
            return Err(Box::new(
                AgentRuntimeError::new(
                    AgentRuntimeErrorType::AiServiceError,
                    "The AI model returned an empty response with no content, tool calls, or thinking."
                        .to_string(),
                )
                .with_code("RUST_EXECUTOR_EMPTY_RESPONSE"),
            ));
        }
    }
    // The provider rejected the effort and the retry without it succeeded:
    // tell the chat once (#3256). Set only when the client newly marks it.
    if let Some(fallback) = &chat.effort_fallback {
        sink.llm_effort_omitted(effort_omitted_event(request, fallback));
    }
    Ok(chat)
}

/// RAII guard that clears `waitingForSlot` when the waiting future ends —
/// on acquire success, on error, and on task abort/drop (#3484 G1.1 / AC4).
struct WaitingForSlotGuard<'a> {
    dispatcher: Option<&'a Arc<dyn AgentEventDispatcher>>,
    session_id: &'a str,
}

impl Drop for WaitingForSlotGuard<'_> {
    fn drop(&mut self) {
        if let Some(d) = self.dispatcher {
            let _ = d.emit_agent_event(AgentEvent::WaitingForSlot {
                session_id: self.session_id.to_string(),
                waiting_for_slot: false,
            });
        }
    }
}

/// Acquire a per-provider LLM request permit from the concurrency gate,
/// announcing `waitingForSlot` only when actually queued (#3435).
/// Cancel-while-queued uses the session cancellation token when available.
async fn acquire_provider_permit(
    gate: &ConcurrencyGate,
    provider_id: &str,
    session_id: &str,
    dispatcher: Option<&Arc<dyn AgentEventDispatcher>>,
) -> Result<crate::agent::concurrency::LlmRequestPermit, Box<AgentRuntimeError>> {
    // Fast path: try without blocking.
    if let Some(permit) = gate.try_acquire_llm_request(provider_id).await {
        return Ok(permit);
    }

    // Slow path: announce waiting and block (cancellable when the session exists).
    if let Some(d) = dispatcher {
        let _ = d.emit_agent_event(AgentEvent::WaitingForSlot {
            session_id: session_id.to_string(),
            waiting_for_slot: true,
        });
    }
    // The guard clears the flag on every exit path — acquire success, error,
    // and task abort: `JoinHandle::abort()` drops this future at its `.await`
    // point, so an explicit emit after the await would never run (#3484 G1.1).
    let _waiting_guard = WaitingForSlotGuard {
        dispatcher,
        session_id,
    };

    let result = match crate::state::try_get_active_sessions() {
        Some(sessions) => {
            match crate::agent::concurrency::session_cancel_token(sessions, session_id).await {
                Some(token) => {
                    gate.acquire_llm_request_cancellable(provider_id, &token)
                        .await
                }
                None => gate.acquire_llm_request(provider_id).await,
            }
        }
        None => gate.acquire_llm_request(provider_id).await,
    };

    result.map_err(|msg| {
        let code = if msg.contains("Cancelled") {
            "CONCURRENCY_GATE_CANCELLED"
        } else {
            "CONCURRENCY_GATE_CLOSED"
        };
        Box::new(AgentRuntimeError::new(AgentRuntimeErrorType::AiServiceError, msg).with_code(code))
    })
}

pub(super) async fn run_completion(
    request: &CompletionRequest,
    config: &ExecutorConfig,
    sink: &dyn ResponseSink,
) -> Result<Message, Box<AgentRuntimeError>> {
    let GenerationSettings {
        options,
        retry,
        default_max_tokens,
        preserve_reasoning_during_compaction: _,
    } = generation_settings().await;
    let max_tokens = request.max_tokens.or(default_max_tokens);
    let request_tools = request.available_tools.as_deref().unwrap_or(&[]);

    let gate = crate::state::get_concurrency_gate();
    let dispatcher = crate::state::try_get_event_dispatcher();

    // Primary call: acquire permit for the primary provider.
    let _primary_permit = acquire_provider_permit(
        gate,
        &request.provider,
        &request.session_id,
        dispatcher.as_ref(),
    )
    .await?;

    let primary = complete_once(
        &request.provider,
        &request.model,
        request,
        config,
        sink,
        options,
        retry,
        max_tokens,
        request_tools,
    )
    .await;

    // Drop the primary permit before attempting fallback.
    drop(_primary_permit);

    let chat = match primary {
        Ok(chat) => chat,
        Err(primary_error) => {
            let Some(fallback) = read_fallback_model().await else {
                return Err(primary_error);
            };
            if fallback.provider == request.provider && fallback.model == request.model {
                return Err(primary_error);
            }
            // Fallback must also be answerable on the Rust path.
            if !llm_client::is_supported(&fallback.provider) {
                return Err(primary_error);
            }
            log::warn!(
                "Rust LLM executor: primary {}:{} failed; trying fallback {}:{}",
                request.provider,
                request.model,
                fallback.provider,
                fallback.model
            );
            // Tell the chat before the retry, so the switch is not silent (#2961).
            sink.llm_fallback_notice(fallback_notice_event(request, &primary_error, &fallback));

            // Acquire permit for the fallback provider (may differ from primary).
            let _fallback_permit = acquire_provider_permit(
                gate,
                &fallback.provider,
                &request.session_id,
                dispatcher.as_ref(),
            )
            .await?;

            complete_once(
                &fallback.provider,
                &fallback.model,
                request,
                config,
                sink,
                options,
                RetryPolicy::NONE,
                max_tokens,
                request_tools,
            )
            .await
            .map_err(|fallback_error| {
                log::warn!(
                    "Rust LLM executor: fallback {}:{} also failed: {}",
                    fallback.provider,
                    fallback.model,
                    fallback_error.display_message
                );
                primary_error
            })?
        }
    };
    Ok(assistant_message(request, chat))
}

pub(super) async fn run_compaction(
    request: &CompactRequest,
    model: &str,
    provider_id: &str,
    system_prompt: Option<&str>,
    available_tools: Option<&[MCPTool]>,
    config: &ExecutorConfig,
) -> Result<(String, CompactStreamMeta), Box<AgentRuntimeError>> {
    // Acquire per-provider LLM request permit for compaction.
    let gate = crate::state::get_concurrency_gate();
    let dispatcher = crate::state::try_get_event_dispatcher();
    let _permit =
        acquire_provider_permit(gate, provider_id, &request.session_id, dispatcher.as_ref())
            .await?;

    let GenerationSettings {
        mut options,
        retry,
        default_max_tokens,
        preserve_reasoning_during_compaction,
    } = generation_settings().await;
    // Compaction summaries keep the thinking budget by default (#3381), so
    // the provider's prompt-cache prefix stays valid across compaction.
    // Turning the setting off restores the #2760 behavior of omitting the
    // effort to save summary tokens.
    if !preserve_reasoning_during_compaction {
        options.thinking_effort = ThinkingEffort::Off;
    }

    // Same media recovery as completions (#3090): a history with rejected
    // media must not fail compaction on the Rust path.
    let mut active_messages = strip_media_for_known_route(
        provider_id,
        model,
        &request.messages,
        &request.session_id,
        " during compaction",
    )
    .await;
    // Bound media in the throwaway summary request (#3500): token preflight
    // counts media as a fixed placeholder, so a media-heavy history could
    // otherwise make the compaction call itself exceed provider media limits
    // with no recovery. Older media becomes a text placeholder before
    // hydration (no file reads for retired items); the summary keeps the most
    // recent items live. Stored messages and the normal outbound prefix are
    // untouched.
    active_messages = cap_media_items_for_compaction(&active_messages);
    active_messages = hydrate_messages_media(&active_messages, &request.session_id).await;

    let provider = provider_for(provider_id, config).await?;
    // The parent tool declarations ride along so the provider's prompt-cache
    // prefix (tools, system, history) still matches the parent turn (#1797,
    // #3298); calling is disabled so the summary stays plain text. Ollama has
    // no reliable disable mode and omits the tools in its own `build_body`.
    let tools: &[MCPTool] = available_tools.unwrap_or_default();
    let build_chat_request = |messages: &[Message]| {
        let mut chat_request = convert::chat_request(
            model,
            system_prompt,
            messages,
            tools,
            default_max_tokens,
            options,
        );
        chat_request.disable_tool_use = true;
        chat_request
    };
    let chat_request = build_chat_request(&active_messages);
    let chat = match llm_client::complete(provider.as_ref(), &chat_request, retry).await {
        Ok(chat) => chat,
        Err(error) if should_attempt_media_assist_fallback(&error, &active_messages) => {
            active_messages = strip_media_after_rejection(
                provider_id,
                model,
                &active_messages,
                &request.session_id,
                " during compaction",
            )
            .await;
            llm_client::complete(
                provider.as_ref(),
                &build_chat_request(&active_messages),
                RetryPolicy::NONE,
            )
            .await
            .map_err(runtime_error)?
        }
        Err(error) => return Err(runtime_error(error)),
    };
    let usage = chat.usage.as_ref();
    let meta = CompactStreamMeta {
        finish_reason: chat.finish_reason.clone(),
        prompt_tokens: usage.map(|usage| usage.prompt_tokens),
        completion_tokens: usage.map(|usage| usage.completion_tokens),
        total_tokens: usage.map(|usage| usage.total_tokens),
        cached_prompt_tokens: usage.and_then(|usage| usage.cached_prompt_tokens),
    };
    Ok((chat.content, meta))
}
