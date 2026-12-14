//! Token-limit enforcement for the final message selection.

use crate::agent::events::AgentEventDispatcher;
use crate::agent::llm::completion::context::{uses_compaction_strategy, ContextManagementSettings};
use crate::agent::llm::completion::request::context_selection::trigger_preflight_compaction_for_messages_or_error;
use crate::agent::llm::types::{AgentRuntimeError, AgentRuntimeErrorType, CompactionParentRequest};
use crate::agent::state::AgentSession;
use crate::models::chat::Message;
use crate::repositories::SessionRepository;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

#[allow(clippy::too_many_arguments)]
pub(super) async fn check_token_limit(
    final_messages: Vec<Message>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    session_name: &str,
    context_settings: &ContextManagementSettings,
    system_prompt_tokens: usize,
    tools_tokens: usize,
    preserved_calibration_ratio: Option<f64>,
    compact_summary_injected: bool,
    normalized_messages: &[Message],
    compaction_parent_request: Option<CompactionParentRequest>,
    measured_output_tokens_reserve: usize,
) -> Result<Vec<Message>, AgentRuntimeError> {
    let live_media_items =
        crate::agent::llm::rust_executor::media_hydration::count_media_items(&final_messages);
    let max_live_media_items =
        crate::agent::llm::rust_executor::media_hydration::MAX_LIVE_MEDIA_ITEMS;
    let media_over_budget = live_media_items > max_live_media_items;

    if !uses_compaction_strategy(&context_settings.context_strategy) {
        // The media budget holds under every context strategy (#3500 round 2):
        // the sliding-window strategy ("window") runs no compaction, so an
        // over-budget selection is capped directly before send instead of
        // leaving provider count/size rejections without a recovery path.
        if media_over_budget {
            log::info!(
                "🖼️ Rust preflight media budget exceeded under '{}' strategy: session={}, live_media_items={}, max_live_media_items={}, selected_message_count={} — capping outbound media",
                context_settings.context_strategy,
                session_id,
                live_media_items,
                max_live_media_items,
                final_messages.len()
            );
            return Ok(
                crate::agent::llm::rust_executor::media_hydration::cap_media_items_to_budget(
                    &final_messages,
                ),
            );
        }
        return Ok(final_messages);
    }

    let safe_input_token_limit = context_settings.max_input_context;
    let prompt_anchored_total_tokens =
        crate::agent::llm::token_utils::calculate_prompt_anchored_total_tokens(
            &final_messages,
            system_prompt_tokens,
            tools_tokens,
        );
    let conservative_preflight_tokens =
        crate::agent::llm::token_utils::calculate_conservative_preflight_prompt_tokens(
            &final_messages,
            system_prompt_tokens,
            tools_tokens,
            preserved_calibration_ratio,
        );
    let effective_input_budget = crate::agent::llm::token_utils::calculate_effective_input_budget(
        safe_input_token_limit,
        measured_output_tokens_reserve,
    );
    let total_budget_tokens =
        conservative_preflight_tokens.saturating_add(measured_output_tokens_reserve);
    let preflight_metrics = crate::agent::events::PreflightTokenMetrics {
        conservative_prompt_tokens: conservative_preflight_tokens,
        prompt_anchored_total_tokens,
        safe_input_token_limit,
        measured_output_tokens_reserve,
        effective_input_budget,
        total_budget_tokens,
        system_prompt_tokens,
        tools_tokens,
        selected_message_count: final_messages.len(),
        compact_summary_injected,
        preserved_calibration_ratio,
    };
    let event = crate::agent::events::AgentEvent::PreflightTokenMetricsUpdated {
        session_id: session_id.to_string(),
        metrics: preflight_metrics.clone(),
    };
    let _ = dispatcher.emit_agent_event(event);

    // Persist the numbers the gauge just showed, so a session switch or an app
    // restart paints the last usage instead of `—` until the next message
    // (#3526). The write is auxiliary: a failure only logs, never blocks the
    // request that is already about to be sent.
    if let Some(repository) = crate::state::try_get_session_repository() {
        if let Err(store_error) = repository
            .set_last_preflight_token_metrics(session_id, Some(&preflight_metrics))
            .await
        {
            log::error!(
                "Session {} could not persist its preflight token metrics: {}",
                session_id,
                store_error
            );
        }
    }

    let tokens_over_budget = total_budget_tokens >= safe_input_token_limit;

    if !tokens_over_budget && !media_over_budget {
        return Ok(final_messages);
    }

    let compact_context_record = {
        let active = active_sessions.read().await;
        active
            .get(session_id)
            .map(|session| session.compact_context.clone())
    };
    let compact_context_record = match compact_context_record {
        Some(handle) => handle.read().await.clone(),
        None => None,
    };

    let compaction_limit = effective_input_budget
        .saturating_sub(system_prompt_tokens)
        .saturating_sub(tools_tokens)
        .saturating_sub(1500); // 1500 tokens for summary safety margin

    // Media-budget overflow while tokens still fit (#3500): token preflight
    // counts media as a fixed placeholder, so a media-heavy history can exceed
    // provider image-count / payload limits without ever tripping the token
    // gate — and those rejections (413, "too many images" 400) are not context
    // overflows and have no media-assist recovery. Recover here instead:
    // best-effort compaction folds older media into the summary; when
    // compaction cannot run or cannot reduce the media (no resume-fit target,
    // same-tail decline, or compaction failure), the outbound is capped to the
    // budget so the send itself can never exceed it.
    if media_over_budget && !tokens_over_budget {
        log::info!(
            "🖼️ Rust preflight media budget exceeded: session={}, live_media_items={}, max_live_media_items={}, selected_message_count={}, compact_summary_injected={} — attempting best-effort compaction (capped send otherwise)",
            session_id,
            live_media_items,
            max_live_media_items,
            final_messages.len(),
            compact_summary_injected
        );
        let has_compaction_target =
            crate::agent::llm::completion::compaction::has_prompt_checkpoint_compaction_target(
                normalized_messages,
                compact_context_record.as_ref(),
                compaction_limit,
            );
        if has_compaction_target {
            match trigger_preflight_compaction_for_messages_or_error(
                active_sessions,
                dispatcher,
                session_id,
                session_name,
                normalized_messages,
                compaction_parent_request.clone(),
                measured_output_tokens_reserve,
            )
            .await
            {
                Ok(true) => {
                    return Err(AgentRuntimeError::new(
                        AgentRuntimeErrorType::AiServiceError,
                        "Compaction triggered",
                    )
                    .with_code("COMPACTION_TRIGGERED_OK"));
                }
                Ok(false) => {}
                Err(error) => log::warn!(
                    "Rust preflight media compaction unavailable for session {}: {}; sending capped request",
                    session_id,
                    error
                ),
            }
        }
        // Bounded-send guarantee: compaction ran, was declined, or failed —
        // the budget must hold on the wire, so cap whatever media remains.
        return Ok(
            crate::agent::llm::rust_executor::media_hydration::cap_media_items_to_budget(
                &final_messages,
            ),
        );
    }

    let selected_message_breakdown =
        crate::agent::llm::token_utils::summarize_message_token_breakdown(&final_messages);
    log::info!(
        "⛔ Rust preflight blocked LLM request: session={}, conservative_prompt_tokens={}, measured_output_tokens_reserve={}, total_budget_tokens={}, effective_input_budget={}, safe_input_token_limit={}, compact_summary_injected={}, selected_message_count={}, system_prompt_tokens={}, tools_tokens={}, preserved_calibration_ratio={}, selected_breakdown=[{}]",
        session_id,
        conservative_preflight_tokens,
        measured_output_tokens_reserve,
        total_budget_tokens,
        effective_input_budget,
        safe_input_token_limit,
        compact_summary_injected,
        final_messages.len(),
        system_prompt_tokens,
        tools_tokens,
        preserved_calibration_ratio
            .map(|ratio| format!("{:.4}", ratio))
            .unwrap_or_else(|| "none".to_string()),
        selected_message_breakdown
    );

    // INVALID_CONTEXT_STATE only when no ownership-safe *resume-fit* split exists.
    // Do not hard-fail merely because a prompt-token checkpoint is missing —
    // checkpoints seed candidates; resume fitness is the gate.
    // Spec: docs/specs/message-compaction.md §6.
    if !crate::agent::llm::completion::compaction::has_prompt_checkpoint_compaction_target(
        normalized_messages,
        compact_context_record.as_ref(),
        compaction_limit,
    ) {
        return Err(
            AgentRuntimeError::new(
                AgentRuntimeErrorType::ContextLimitError,
                "This session needs a larger context limit. Open Settings, raise Max Input Context, then try again.",
            )
            .with_code("INVALID_CONTEXT_STATE")
            .with_original_error(serde_json::json!({
                "sessionId": session_id,
                "conservativePromptTokens": conservative_preflight_tokens,
                "measuredOutputTokensReserve": measured_output_tokens_reserve,
                "totalBudgetTokens": total_budget_tokens,
                "effectiveInputBudget": effective_input_budget,
                "safeInputTokenLimit": safe_input_token_limit,
                "compactSummaryInjected": compact_summary_injected,
                "selectedMessageCount": final_messages.len(),
                "systemPromptTokens": system_prompt_tokens,
                "toolsTokens": tools_tokens,
                "preservedCalibrationRatio": preserved_calibration_ratio,
                "selectedBreakdown": selected_message_breakdown,
                "normalPathLossyFallbackAllowed": false,
                // Historical field: kept false so clients do not reintroduce a
                // checkpoint-only hard gate. Resume-fit is authoritative.
                "requiresPromptTokenCheckpoint": false,
                "requiresOwnershipSafeResumeFitSplit": true,
                "technicalMessage": "Prepared payload exceeds the effective context limit, but there is no ownership-safe compaction split that can reduce the live prompt. This session state is invalid and must not be committed.",
            })),
        );
    }

    if trigger_preflight_compaction_for_messages_or_error(
        active_sessions,
        dispatcher,
        session_id,
        session_name,
        normalized_messages,
        compaction_parent_request.clone(),
        measured_output_tokens_reserve,
    )
    .await?
    {
        return Err(AgentRuntimeError::new(
            AgentRuntimeErrorType::AiServiceError,
            "Compaction triggered",
        )
        .with_code("COMPACTION_TRIGGERED_OK"));
    }

    Err(
        AgentRuntimeError::new(
            AgentRuntimeErrorType::ContextLimitError,
            format!(
                "Prepared payload exceeds the effective context limit before send ({} total budget tokens >= {} input limit; conservative input={}, reserved output={}), and normal compact-mode requests must not be silently trimmed. Trigger preflight compaction or fail explicitly.",
                total_budget_tokens,
                safe_input_token_limit,
                conservative_preflight_tokens,
                measured_output_tokens_reserve
            ),
        )
        .with_code("RUST_PREFLIGHT_CONTEXT_LIMIT")
        .with_original_error(serde_json::json!({
            "sessionId": session_id,
            "conservativePromptTokens": conservative_preflight_tokens,
            "measuredOutputTokensReserve": measured_output_tokens_reserve,
            "totalBudgetTokens": total_budget_tokens,
            "effectiveInputBudget": effective_input_budget,
            "safeInputTokenLimit": safe_input_token_limit,
            "compactSummaryInjected": compact_summary_injected,
            "selectedMessageCount": final_messages.len(),
            "systemPromptTokens": system_prompt_tokens,
            "toolsTokens": tools_tokens,
            "preservedCalibrationRatio": preserved_calibration_ratio,
            "selectedBreakdown": selected_message_breakdown,
            "normalPathLossyFallbackAllowed": false,
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::events::AgentEvent;
    use crate::agent::lifecycle::creation::test_support::init_isolated_test_env;
    use crate::agent::llm::rust_executor::media_hydration::{
        count_media_items, MAX_LIVE_MEDIA_ITEMS,
    };
    use crate::agent::llm::types::{CompactStateEvent, CompletionCancelRequest};
    use crate::agent::state::{build_test_session, CompactionKind};
    use crate::mcp::types::MCPContent;
    use crate::models::chat::MessageSource;

    struct NoOpDispatcher;

    impl AgentEventDispatcher for NoOpDispatcher {
        fn emit_agent_event(&self, _event: AgentEvent) -> Result<(), String> {
            Ok(())
        }
        fn emit_compact_state(&self, _event: CompactStateEvent) -> Result<(), String> {
            Ok(())
        }
        fn emit_completion_cancel(&self, _request: CompletionCancelRequest) -> Result<(), String> {
            Ok(())
        }
    }

    fn make_message(id: &str, role: &str, content: Vec<MCPContent>) -> Message {
        Message {
            id: id.to_string(),
            session_id: "s1".to_string(),
            role: role.to_string(),
            content,
            tool_calls: None,
            tool_call_id: (role == "tool").then(|| format!("call-{id}")),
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

    /// Lazy (`data: None`, `uri: Some`) image part — the pre-hydration form
    /// preflight sees, and counted by `count_media_items` alike.
    fn image_part(n: usize) -> MCPContent {
        MCPContent::Image {
            data: None,
            uri: Some(format!(
                "file:///ws/.libragent/tool-results/media/img-{n}.png"
            )),
            mime_type: "image/png".to_string(),
        }
    }

    /// `total` media parts spread over up to 3 tool messages.
    fn media_messages(total: usize) -> Vec<Message> {
        let per = total.div_ceil(3);
        let mut out = Vec::new();
        let (mut next, mut idx) = (0usize, 0usize);
        while next < total {
            let take = per.min(total - next);
            out.push(make_message(
                &format!("m{idx}"),
                "tool",
                (next..next + take).map(image_part).collect(),
            ));
            next += take;
            idx += 1;
        }
        out
    }

    fn placeholder_count(messages: &[Message]) -> usize {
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

    async fn run_preflight(
        strategy: &str,
        messages: Vec<Message>,
        normalized: &[Message],
    ) -> Result<Vec<Message>, AgentRuntimeError> {
        // Empty sessions map: no live session record, so the compaction
        // context lookup yields None and a trigger attempt fails cleanly
        // ("Session not found") — deterministic, offline, no LLM involved.
        let active_sessions: Arc<RwLock<HashMap<String, AgentSession>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let dispatcher = NoOpDispatcher;
        check_token_limit(
            messages,
            &active_sessions,
            &dispatcher,
            "s1",
            "Test Session",
            &ContextManagementSettings {
                context_strategy: strategy.to_string(),
                window_size: 50,
                max_input_context: 1_000_000,
                tool_call_group_visible_count: 5,
            },
            0,
            0,
            None,
            false,
            normalized,
            None,
            0,
        )
        .await
    }

    #[tokio::test]
    async fn window_strategy_caps_over_budget_media_before_send() {
        let messages = media_messages(MAX_LIVE_MEDIA_ITEMS + 1);
        let result = run_preflight("window", messages, &[]).await.unwrap();

        // The budget holds on the wire: capped send, not unbounded pass-through.
        assert_eq!(count_media_items(&result), MAX_LIVE_MEDIA_ITEMS);
        assert_eq!(placeholder_count(&result), 1);
        // Message order and ids survive; only media parts were retired.
        assert_eq!(result.len(), 3);
        assert_eq!(result[0].id, "m0");
        assert_eq!(result[2].id, "m2");
    }

    #[tokio::test]
    async fn window_strategy_passes_through_within_budget() {
        let messages = media_messages(MAX_LIVE_MEDIA_ITEMS);
        let result = run_preflight("window", messages.clone(), &[])
            .await
            .unwrap();

        assert_eq!(count_media_items(&result), MAX_LIVE_MEDIA_ITEMS);
        assert_eq!(placeholder_count(&result), 0);
        // Untouched pass-through: byte-identical selection.
        assert_eq!(
            serde_json::to_string(&result).unwrap(),
            serde_json::to_string(&messages).unwrap()
        );
    }

    #[tokio::test]
    async fn compact_strategy_caps_when_no_compaction_target() {
        // Over media budget with tokens fitting (1M input limit vs ~18 media
        // placeholders). Production no-target is near-unreachable (resume-fit
        // almost always finds a split), so the empty-normalized seam is the
        // practical way to exercise the declined path: no target exists, the
        // trigger is skipped, and the send must still be capped.
        let messages = media_messages(MAX_LIVE_MEDIA_ITEMS + 2);
        let result = run_preflight("compact", messages, &[]).await.unwrap();

        assert_eq!(count_media_items(&result), MAX_LIVE_MEDIA_ITEMS);
        assert_eq!(placeholder_count(&result), 2);
    }

    #[tokio::test]
    async fn compact_strategy_caps_when_compaction_trigger_fails() {
        // Non-empty normalized messages: a resume-fit target exists, so the
        // trigger runs — and fails cleanly because the session is not live
        // (offline test). The failure is swallowed and the send is capped.
        let messages = media_messages(MAX_LIVE_MEDIA_ITEMS + 2);
        let result = run_preflight("compact", messages.clone(), &messages)
            .await
            .unwrap();

        assert_eq!(count_media_items(&result), MAX_LIVE_MEDIA_ITEMS);
        assert_eq!(placeholder_count(&result), 2);
        // Capping must not drop or reorder messages.
        assert_eq!(result.len(), messages.len());
    }

    /// Realistic conversation with an over-budget media load: a Ui user
    /// message carrying inline screenshots (a real production form — see
    /// `preserves_already_inlined_user_pasted_images`), an assistant reply,
    /// and a follow-up user message. User/assistant messages with explicit
    /// sources are what the compaction payload builder accepts as external
    /// request messages (tool-only synthetic messages get filtered out).
    fn conversation_with_media_over_budget() -> Vec<Message> {
        let mut u1 = make_message(
            "u1",
            "user",
            vec![MCPContent::Text {
                text: "analyze these screenshots".to_string(),
            }],
        );
        u1.content
            .extend((0..MAX_LIVE_MEDIA_ITEMS + 2).map(image_part));
        u1.source = Some(MessageSource::Ui);
        let mut a1 = make_message(
            "a1",
            "assistant",
            vec![MCPContent::Text {
                text: "working on it".to_string(),
            }],
        );
        a1.source = Some(MessageSource::Assistant);
        let mut u2 = make_message(
            "u2",
            "user",
            vec![MCPContent::Text {
                text: "and the summary?".to_string(),
            }],
        );
        u2.source = Some(MessageSource::Ui);
        vec![u1, a1, u2]
    }

    #[tokio::test]
    async fn compact_strategy_signals_triggered_when_compaction_is_in_flight() {
        // Success branch of the media-triggered compaction: a live session
        // whose compaction state is already in flight makes the preflight
        // trigger take the reuse path (Ok(true)) without dispatching an LLM
        // compaction, so check_token_limit surfaces COMPACTION_TRIGGERED_OK
        // for the orchestration retry instead of sending. Global state
        // (settings/hooks repos) is isolated like the
        // session_manager/compact/persistence.rs tests.
        let _lock = crate::state::lock_test_global_state().await;
        let _env = init_isolated_test_env().await;

        let session_id = "s1-trigger";
        let session = build_test_session(session_id);
        // Pre-arm the in-flight compaction state with a foreign tail so the
        // same-tail guard cannot decline the trigger.
        session
            .compaction
            .try_begin(
                CompactionKind::Preflight,
                Some("pre-existing-in-flight-tail".to_string()),
                1_000,
            )
            .await;
        let active_sessions: Arc<RwLock<HashMap<String, AgentSession>>> = Arc::new(RwLock::new(
            HashMap::from([(session_id.to_string(), session)]),
        ));

        let messages = conversation_with_media_over_budget();
        let dispatcher = NoOpDispatcher;
        let result = check_token_limit(
            messages.clone(),
            &active_sessions,
            &dispatcher,
            session_id,
            "Trigger Session",
            &ContextManagementSettings {
                context_strategy: "compact".to_string(),
                window_size: 50,
                max_input_context: 1_000_000,
                tool_call_group_visible_count: 5,
            },
            0,
            0,
            None,
            false,
            &messages,
            None,
            0,
        )
        .await;

        match result {
            Err(error) => assert_eq!(
                error
                    .details
                    .as_ref()
                    .and_then(|details| details.error_code.as_deref()),
                Some("COMPACTION_TRIGGERED_OK"),
                "expected the triggered-compaction signal, got {error:?}"
            ),
            Ok(sent) => panic!(
                "expected COMPACTION_TRIGGERED_OK, but the request was sent with {} media items",
                count_media_items(&sent)
            ),
        }
    }
}
