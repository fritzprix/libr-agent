use super::config::ExecutorConfig;
use super::convert::{self, GenerationOptions};
use super::events::{
    effort_omitted_event, fallback_notice_event, retrying_event, stream_delta_event,
    stream_reset_event, ResponseSink,
};
use super::media_assist_fallback::{
    confirm_strip_mimes_for_route, confirmed_strip_mimes_for_route, convert_video_parts_to_text,
    messages_have_multimodal_parts, prepare_messages_for_target_mimes,
    should_attempt_media_assist_fallback, MediaRejectionProbe, ProbeOutcome,
};
use super::media_hydration::{cap_oversized_video_parts, hydrate_messages_media};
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
use crate::agent::events::AgentEventDispatcher;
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

/// The provider that serializes video as a text placeholder instead of
/// rejecting it (#3758): its video never triggers the media-assist fallback,
/// so it must be converted before send.
fn is_anthropic(provider: &str) -> bool {
    provider == "anthropic"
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

/// Strips the route's confirmed-rejected MIME types before the first call
/// (#3090, scoped per MIME type by #3864): media the provider already
/// accepted is delivered untouched. `context` names the caller in the log
/// line.
async fn strip_media_for_known_route(
    provider_id: &str,
    model: &str,
    messages: &[Message],
    session_id: &str,
    context: &str,
) -> Vec<Message> {
    let target = confirmed_strip_mimes_for_route(provider_id, model);
    if target.is_empty() || !messages_have_multimodal_parts(messages) {
        return messages.to_vec();
    }
    let (prepared, used_plugin) =
        prepare_messages_for_target_mimes(messages, session_id, &target).await;
    log::info!(
        "Rust LLM executor: media-assist pre-strip for remembered route {provider_id}:{model} mimes={target:?}{context} (used_plugin={used_plugin})"
    );
    prepared
}

/// The one outbound media pipeline shared by normal completions and
/// compaction (#3855): convert Anthropic video (#3758 — its video never
/// triggers a rejection, so it is always converted before send; the old
/// `!should_strip_for_route` gate is gone because #3864 strips per confirmed
/// MIME type instead), strip the route's confirmed-rejected MIME types
/// (#3090, #3864), cap oversized videos before hydration reads their bytes
/// (#3758), then hydrate workspace `file://` media back to base64 (#3316).
/// Both request kinds must run the exact same steps: the compaction path's
/// old media cap (#3500) replaced the oldest media message in the prefix
/// with a placeholder, which broke the provider prompt cache at that point
/// and forced a full chunked re-prefill. Provider payload limits are
/// recovered reactively instead — a 413 or image-count rejection classifies
/// as a context overflow (`llm-client`), which steps the compaction ladder.
/// `context` names the caller in the log line only; it never changes the
/// result.
async fn prepare_outbound_media_messages(
    provider_id: &str,
    model: &str,
    messages: &[Message],
    session_id: &str,
    context: &str,
) -> Vec<Message> {
    let mut active_messages = if is_anthropic(provider_id) {
        convert_video_parts_to_text(messages, session_id).await
    } else {
        messages.to_vec()
    };
    active_messages =
        strip_media_for_known_route(provider_id, model, &active_messages, session_id, context)
            .await;
    active_messages = cap_oversized_video_parts(&active_messages, session_id).await;
    active_messages = hydrate_messages_media(&active_messages, session_id).await;
    active_messages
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
    // The one outbound media pipeline, shared with compaction (#3855).
    let mut active_messages = prepare_outbound_media_messages(
        provider_id,
        model,
        &request.messages,
        &request.session_id,
        "",
    )
    .await;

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
    // retry with a stripped transcript.
    let emit = |delta| {
        has_yielded.store(true, Ordering::Relaxed);
        sink.llm_stream_delta(stream_delta_event(request, delta));
    };
    // Per-MIME probe→confirm retry loop (#3864): each clean multimodal
    // rejection advances the probe plan by one attempt — one unproven MIME
    // type stripped alone, then (with more than one candidate) all of them
    // together. The first attempt that succeeds confirms exactly the MIME
    // types its attempt stripped; a rejected attempt confirms nothing. The
    // candidates come from the request's own parts, never from the error
    // text.
    let mut policy = retry;
    let mut probe: Option<MediaRejectionProbe> = None;
    let mut pending_confirm: Vec<String> = Vec::new();
    let mut chat = loop {
        match llm_client::complete_with_observer(
            provider.as_ref(),
            &chat_request,
            policy,
            &emit,
            // The client retries the failed call on its own: show a neutral
            // "reconnecting" line while each retry waits (#3398).
            &mut |notice| sink.llm_retrying(retrying_event(request, notice)),
        )
        .await
        {
            Ok(chat) => break chat,
            Err(error)
                if !has_yielded.load(Ordering::Relaxed)
                    && should_attempt_media_assist_fallback(&error, &active_messages) =>
            {
                log::warn!(
                    "Rust LLM executor: media-assist fallback for {provider_id}:{model} (status={:?}, kind={:?}, message={:?}); probing per MIME type",
                    error.status,
                    error.kind,
                    error.message
                );
                let probe_state =
                    probe.get_or_insert_with(|| MediaRejectionProbe::new(&active_messages));
                match probe_state.next(&request.session_id).await {
                    ProbeOutcome::Retry {
                        messages,
                        confirm_on_success,
                    } => {
                        active_messages = messages;
                        pending_confirm = confirm_on_success;
                        policy = RetryPolicy::NONE;
                        chat_request = build_chat_request(&active_messages);
                    }
                    ProbeOutcome::Done => return Err(runtime_error(error)),
                }
            }
            Err(error) => return Err(runtime_error(error)),
        }
    };
    if !pending_confirm.is_empty() {
        confirm_strip_mimes_for_route(provider_id, model, &pending_confirm);
    }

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

/// Map a provider-slot failure to the executor error type. The code decides how
/// the caller ends the turn: `CONCURRENCY_GATE_CANCELLED` is a quiet abort
/// (the session was paused, stopped, or terminated while queued, #3538).
fn slot_error(error: crate::agent::concurrency::ProviderSlotError) -> Box<AgentRuntimeError> {
    Box::new(
        AgentRuntimeError::new(
            AgentRuntimeErrorType::AiServiceError,
            error.message().to_string(),
        )
        .with_code(error.code()),
    )
}

/// Take the provider slot for one LLM call (#3538).
///
/// A `Busy` session keeps the slot for the rest of its workflow; a session that
/// is not `Busy` (manual compaction) or not loaded (tests) gets a local RAII
/// permit that the returned binding drops with the call.
async fn ensure_provider_slot(
    gate: &ConcurrencyGate,
    session_id: &str,
    provider_id: &str,
    dispatcher: Option<&Arc<dyn AgentEventDispatcher>>,
) -> Result<crate::agent::concurrency::SessionProviderPermit, Box<AgentRuntimeError>> {
    crate::agent::concurrency::ensure_session_provider_permit(
        gate,
        crate::state::try_get_active_sessions(),
        session_id,
        provider_id,
        dispatcher,
    )
    .await
    .map_err(slot_error)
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

    // Primary call: the session keeps its provider slot across the workflow's
    // tool ↔ LLM turns, so consecutive turns do not release/re-acquire it
    // (#3538).
    let primary_slot = ensure_provider_slot(
        gate,
        &request.session_id,
        &request.provider,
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

    // Drop the primary slot before attempting fallback. For a `Busy` session the
    // permit lives on the session, and the fallback acquire swaps it when the
    // provider differs (never two permits at once).
    drop(primary_slot);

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

            // Take the fallback provider's slot (may differ from the primary one;
            // the session's slot is swapped, never doubled).
            let _fallback_slot = ensure_provider_slot(
                gate,
                &request.session_id,
                &fallback.provider,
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
    // Take the provider slot for this compaction call (#3538). A preflight
    // compaction inside a `Busy` session reuses the slot that session already
    // holds; a manual `/compact` on a session that is not `Busy` gets a local
    // RAII permit that drops with this call, even on abort.
    let gate = crate::state::get_concurrency_gate();
    let dispatcher = crate::state::try_get_event_dispatcher();
    let _slot =
        ensure_provider_slot(gate, &request.session_id, provider_id, dispatcher.as_ref()).await?;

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

    // The one outbound media pipeline, shared with normal completions
    // (#3855): video conversion, remembered-route strip, oversized-video cap,
    // hydration. The old compaction-only media cap (#3500) is gone — replacing
    // the oldest media message mutated the cached prompt prefix mid-conversation;
    // provider payload limits are recovered reactively instead (a 413 or
    // image-count rejection classifies as a context overflow, `llm-client`).
    let mut active_messages = prepare_outbound_media_messages(
        provider_id,
        model,
        &request.messages,
        &request.session_id,
        " during compaction",
    )
    .await;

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
    let mut chat_request = build_chat_request(&active_messages);
    // The same per-MIME probe→confirm loop as normal completions (#3864,
    // #3855): a compaction rejection probes the request's own MIME types and
    // confirms exactly what a successful attempt stripped.
    let mut policy = retry;
    let mut probe: Option<MediaRejectionProbe> = None;
    let mut pending_confirm: Vec<String> = Vec::new();
    let chat = loop {
        match llm_client::complete(provider.as_ref(), &chat_request, policy).await {
            Ok(chat) => break chat,
            Err(error) if should_attempt_media_assist_fallback(&error, &active_messages) => {
                log::warn!(
                    "Rust LLM executor: media-assist fallback for {provider_id}:{model} during compaction (status={:?}, kind={:?}, message={:?}); probing per MIME type",
                    error.status,
                    error.kind,
                    error.message
                );
                let probe_state =
                    probe.get_or_insert_with(|| MediaRejectionProbe::new(&active_messages));
                match probe_state.next(&request.session_id).await {
                    ProbeOutcome::Retry {
                        messages,
                        confirm_on_success,
                    } => {
                        active_messages = messages;
                        pending_confirm = confirm_on_success;
                        policy = RetryPolicy::NONE;
                        chat_request = build_chat_request(&active_messages);
                    }
                    ProbeOutcome::Done => return Err(runtime_error(error)),
                }
            }
            Err(error) => return Err(runtime_error(error)),
        }
    };
    if !pending_confirm.is_empty() {
        confirm_strip_mimes_for_route(provider_id, model, &pending_confirm);
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use llm_client::LlmError;

    fn lazy_image(i: usize) -> MCPContent {
        MCPContent::Image {
            data: None,
            uri: Some(format!(
                "file:///ws/.libragent/tool-results/media/img-{i}.png"
            )),
            mime_type: "image/png".to_string(),
        }
    }

    fn tool_message(id: &str, content: Vec<MCPContent>) -> Message {
        Message {
            id: id.to_string(),
            session_id: "s3855".to_string(),
            role: "tool".to_string(),
            content,
            tool_calls: None,
            tool_call_id: Some(format!("call-{id}")),
            is_streaming: None,
            thinking: None,
            thinking_signature: None,
            assistant_id: None,
            attachments: None,
            tool_use: None,
            usage: None,
            prompt_tokens: None,
            created_at: 0,
            updated_at: 0,
            source: None,
            error: None,
            metadata: None,
        }
    }

    fn media_count(messages: &[Message]) -> usize {
        messages
            .iter()
            .flat_map(|m| m.content.iter())
            .filter(|part| {
                matches!(
                    part,
                    MCPContent::Image { .. } | MCPContent::Audio { .. } | MCPContent::Video { .. }
                )
            })
            .count()
    }

    fn cap_placeholder_count(messages: &[Message]) -> usize {
        messages
            .iter()
            .flat_map(|m| m.content.iter())
            .filter(|part| {
                matches!(
                    part,
                    MCPContent::Text { text } if text.contains("Historical media omitted")
                )
            })
            .count()
    }

    /// #3855: normal completions and compaction share one outbound media
    /// pipeline. The `context` argument is a log-line label only, so both call
    /// sites must get byte-identical messages from the same history — and no
    /// step retires the oldest media anymore (the removed #3500 cap replaced
    /// them with placeholders on the compaction path only, which mutated the
    /// cached prompt prefix mid-conversation).
    #[tokio::test]
    async fn shared_media_pipeline_is_identical_for_normal_and_compaction() {
        // 17 media items — more than the removed #3500 budget of 16. The
        // lazy (`data: None`, `uri: Some`) form stays untouched when the
        // workspace is unavailable in a unit test, which keeps both runs
        // deterministic.
        let messages: Vec<Message> = (0..17)
            .map(|i| tool_message(&format!("m{i}"), vec![lazy_image(i)]))
            .collect();
        // A provider id no route memory knows, so the strip step is inert.
        let normal = prepare_outbound_media_messages(
            "route-3855-unit",
            "mock-model",
            &messages,
            "s3855",
            "",
        )
        .await;
        let compaction = prepare_outbound_media_messages(
            "route-3855-unit",
            "mock-model",
            &messages,
            "s3855",
            " during compaction",
        )
        .await;

        assert_eq!(
            serde_json::to_string(&normal).unwrap(),
            serde_json::to_string(&compaction).unwrap(),
            "normal and compaction outbound media must be identical"
        );
        assert_eq!(media_count(&normal), 17);
        assert_eq!(media_count(&compaction), 17);
        assert_eq!(cap_placeholder_count(&normal), 0);
        assert_eq!(cap_placeholder_count(&compaction), 0);
    }

    fn role_msg(role: &str, id: &str, content: Vec<MCPContent>) -> Message {
        let mut message = tool_message(id, content);
        message.role = role.to_string();
        message
    }

    fn inline_image() -> MCPContent {
        MCPContent::Image {
            data: Some("AAAA".to_string()),
            uri: None,
            mime_type: "image/png".to_string(),
        }
    }

    /// #3858/#3864: with every latest-turn MIME proven earlier in the thread,
    /// a rejection redacts only the latest turn's media, confirms nothing,
    /// and leaves the route memory untouched — one bad file (a WebP saved as
    /// `.jpg`) must not pre-strip every later valid image on the route.
    #[tokio::test]
    async fn rejection_with_prior_success_redacts_latest_turn_only() {
        use crate::agent::llm::rust_executor::media_assist_fallback::{
            clear_strip_route_memory, should_strip_for_route, MediaRejectionProbe, ProbeOutcome,
        };
        let _lock = crate::state::lock_test_global_state().await;
        clear_strip_route_memory();
        let messages = vec![
            role_msg(
                "user",
                "u1",
                vec![
                    MCPContent::Text {
                        text: "first".to_string(),
                    },
                    inline_image(),
                ],
            ),
            role_msg(
                "assistant",
                "a1",
                vec![MCPContent::Text {
                    text: "done".to_string(),
                }],
            ),
            role_msg(
                "user",
                "u2",
                vec![
                    MCPContent::Text {
                        text: "second".to_string(),
                    },
                    inline_image(),
                ],
            ),
        ];
        let error = LlmError::from_http_status(400, "Could not process image");
        assert!(should_attempt_media_assist_fallback(&error, &messages));
        let mut probe = MediaRejectionProbe::new(&messages);
        let ProbeOutcome::Retry {
            messages: prepared,
            confirm_on_success,
        } = probe.next("s3858").await
        else {
            panic!("expected a latest-turn redaction retry");
        };
        assert!(
            confirm_on_success.is_empty(),
            "#3858: the latest-turn-only case confirms no route MIME"
        );
        assert!(
            !should_strip_for_route("p3858", "m3858"),
            "#3858: selective redaction must not remember the route"
        );
        assert_eq!(
            media_count(&prepared[..2]),
            1,
            "the earlier media (KV-cache prefix) must survive"
        );
        assert_eq!(
            media_count(&prepared[2..]),
            0,
            "the latest turn's media must be redacted"
        );
        assert!(prepared[2]
            .content
            .iter()
            .any(|part| matches!(part, MCPContent::Text { text } if text == "second")));
        assert!(prepared[2].content.iter().any(|part| matches!(
            part,
            MCPContent::Text { text } if text.contains("latest turn")
        )));
        // A second rejection exhausts the plan: the error is surfaced.
        assert!(matches!(probe.next("s3858").await, ProbeOutcome::Done));
    }

    /// #3864: without prior success the latest turn's unproven MIME is
    /// probed alone; the caller confirms exactly that MIME after a
    /// successful retry, and the route then pre-strips it on later turns.
    #[tokio::test]
    async fn rejection_probes_latest_mime_and_confirms_it() {
        use crate::agent::llm::rust_executor::media_assist_fallback::{
            clear_strip_route_memory, confirm_strip_mimes_for_route, should_strip_for_route,
            MediaRejectionProbe, ProbeOutcome,
        };
        let _lock = crate::state::lock_test_global_state().await;
        clear_strip_route_memory();
        let messages = vec![role_msg(
            "user",
            "u1",
            vec![
                MCPContent::Text {
                    text: "hi".to_string(),
                },
                inline_image(),
            ],
        )];
        let error = LlmError::from_http_status(400, "model does not support image input");
        assert!(should_attempt_media_assist_fallback(&error, &messages));
        let mut probe = MediaRejectionProbe::new(&messages);
        let ProbeOutcome::Retry {
            messages: prepared,
            confirm_on_success,
        } = probe.next("s3864").await
        else {
            panic!("expected a probe retry");
        };
        assert_eq!(confirm_on_success, vec!["image/png".to_string()]);
        assert_eq!(media_count(&prepared), 0);
        assert!(prepared[0].content.iter().any(|part| matches!(
            part,
            MCPContent::Text { text } if text.contains("[media-assist")
        )));
        // Confirming after the successful retry remembers the MIME (#3090).
        confirm_strip_mimes_for_route("p3864", "m3864", &confirm_on_success);
        assert!(should_strip_for_route("p3864", "m3864"));
        // One candidate, already probed: the plan is exhausted.
        assert!(matches!(probe.next("s3864").await, ProbeOutcome::Done));
    }
}
