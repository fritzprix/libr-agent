//! The compaction prepare orchestration: builds the summarizer payload from
//! the resume-fit selection, resolves the parent request, applies the active
//! recovery phase (cache alignment, frozen session-context restoration,
//! budget/degraded-tools fitting), and assembles the `CompactRequest`.
//!
//! The resume-boundary invariant is documented on the parent module
//! (`preparation/mod.rs`).

use super::super::diagnostics::log_compaction_input_diagnostics;
use super::super::hints::load_compaction_planning_seeds;
use super::super::payload::{
    apply_compaction_retry_budget, build_compaction_request_payload,
    build_overflow_recovery_compaction_messages, estimate_compaction_non_message_tokens,
    fit_compaction_request_messages_to_limit, CompactionRequestPayload,
};
use super::ladder::{degrade_tools_for_overflow_recovery, should_abort_empty_delta_as_noop};
use super::parent::resolve_parent_request;
use super::session_context::restore_frozen_session_context_blocks;
use super::types::{
    should_noop_empty_compaction_delta, PrepareCompactionRequestInput, PreparedCompactionRequest,
};
use crate::agent::llm::provider_uses_synthetic_session_context;
use crate::agent::llm::types::CompactRequest;
use crate::agent::state::{AgentSession, CompactionRecoveryPhase};
use crate::models::chat::Message;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Phase split of the payload fit (#3667): `CacheAligned` keeps the
/// byte-exact cached-prefix fit; overflow recovery degrades to the lossy
/// FIFO trim instead.
fn fit_compaction_messages_for_phase(
    final_compact_messages: &[Message],
    provider_id: &str,
    effective_input_token_limit: usize,
    system_prompt_tokens: usize,
    tools_tokens: usize,
    recovery_phase: CompactionRecoveryPhase,
) -> Result<Vec<Message>, String> {
    match recovery_phase {
        CompactionRecoveryPhase::CacheAligned => fit_compaction_request_messages_to_limit(
            final_compact_messages,
            provider_id,
            effective_input_token_limit,
            system_prompt_tokens,
            tools_tokens,
        ),
        CompactionRecoveryPhase::OverflowRecovery | CompactionRecoveryPhase::DegradedTools => {
            build_overflow_recovery_compaction_messages(
                final_compact_messages,
                provider_id,
                effective_input_token_limit,
                system_prompt_tokens,
                tools_tokens,
            )
        }
    }
}

pub(super) async fn prepare_compaction_request(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    input: PrepareCompactionRequestInput<'_>,
) -> Result<Option<PreparedCompactionRequest>, String> {
    let PrepareCompactionRequestInput {
        session_id,
        session_name,
        messages,
        split_idx,
        measured_output_tokens_reserve,
        parent_request,
        compact_context_record,
        started_at_ms,
        resume_completion_after_compact,
        recovery_phase,
        retry_attempt,
    } = input;

    // Snapshot goal/todos before clear_todos_after_successful_compaction runs post-persist.
    let planning_seeds = load_compaction_planning_seeds(session_id).await;

    let Some(CompactionRequestPayload {
        compact_messages: base_compact_messages,
        to_id,
        compacted_delta_count,
        reused_prior_summary,
    }) = build_compaction_request_payload(
        session_id,
        messages,
        split_idx,
        compact_context_record.as_ref(),
        started_at_ms,
        planning_seeds,
    )
    else {
        let compact_record_summary = compact_context_record.as_ref().map(|record| {
            let compacted_to_idx = messages
                .iter()
                .position(|message| message.id == record.to_id);
            let first_delta_message_idx = compacted_to_idx.map(|idx| idx.saturating_add(1));
            format!(
                "to_id={}, compacted_to_idx={:?}, first_delta_message_idx={:?}",
                record.to_id, compacted_to_idx, first_delta_message_idx
            )
        });
        log::warn!(
            "⏭️ Preflight compaction payload build returned no-op: session={}, split_idx={}, message_count={}, compact_record={:?}",
            session_id,
            split_idx,
            messages.len(),
            compact_record_summary
        );
        return Ok(None);
    };

    let settings = crate::agent::llm::completion::load_context_management_settings_for_session(
        active_sessions,
        session_id,
    )
    .await;
    let safe_input_token_limit = settings.max_input_context();
    let base_effective_input_budget =
        crate::agent::llm::token_utils::calculate_effective_input_budget(
            safe_input_token_limit,
            measured_output_tokens_reserve,
        );
    let effective_input_token_limit =
        apply_compaction_retry_budget(base_effective_input_budget, retry_attempt);
    let resolved_parent_request =
        resolve_parent_request(active_sessions, session_id, parent_request).await;
    // Cache alignment (#3300, #3384): the compaction request must reuse the
    // provider-cached prefix from the previous completion turn byte-for-byte.
    // Re-running the request layout here would inject a fresh volatile
    // `<session-context>` into the middle of the compacted prefix (synthetic
    // SC providers) or prepend it to an earlier real user message in place
    // (Groq/Cerebras), breaking the cached prefix at that point. The
    // compaction instruction never references session context, so the
    // summarizer does not need it: keep the parent's system prompt and the
    // compacted messages as the payload builder produced them, and restore
    // only the epoch-frozen session-context blocks below so the prefix that
    // the provider cached on the previous turn survives untouched.
    let final_compact_messages = base_compact_messages.clone();
    let final_parent_request = resolved_parent_request;
    let final_parent_request = match (recovery_phase, final_parent_request) {
        // Only DegradedTools may strip verbose schemas. CacheAligned /
        // OverflowRecovery keep the full parent tool list so provider prompt
        // caches can reuse the prior turn's tool-declaration prefix (#1797).
        (CompactionRecoveryPhase::DegradedTools, Some(mut request)) => {
            request.available_tools = request
                .available_tools
                .as_ref()
                .map(|tools| degrade_tools_for_overflow_recovery(tools));
            Some(request)
        }
        (_, request) => request,
    };
    let (system_prompt_tokens, tools_tokens) =
        estimate_compaction_non_message_tokens(final_parent_request.as_ref());
    let provider_id = final_parent_request
        .as_ref()
        .map(|request| request.provider.as_str())
        .unwrap_or("openai");
    // Epoch-frozen session-context blocks (#3384): re-insert the frozen
    // blocks whose anchors survived in the payload, byte-identical to the
    // last normal request, so the provider's cached prefix does not break
    // where a block used to sit. Blocks whose anchor message the payload
    // dropped are skipped. Groq/Cerebras prepend the real session context
    // into a user message instead of frozen blocks, so their payload stays
    // untouched.
    let final_compact_messages = if provider_uses_synthetic_session_context(provider_id) {
        restore_frozen_session_context_blocks(active_sessions, session_id, final_compact_messages)
            .await
    } else {
        final_compact_messages
    };
    let compact_messages = fit_compaction_messages_for_phase(
        &final_compact_messages,
        provider_id,
        effective_input_token_limit,
        system_prompt_tokens,
        tools_tokens,
        recovery_phase,
    )?;

    log_compaction_input_diagnostics(
        session_id,
        provider_id,
        recovery_phase,
        retry_attempt,
        base_compact_messages.len(),
        final_compact_messages.len(),
        &compact_messages,
    );

    // Payload fitting may drop older compaction-input messages, but the resume
    // boundary (`to_id` / split_idx) must stay exactly as selected by resume-fit.
    let boundary_to_id = to_id;
    debug_assert_eq!(
        messages
            .get(split_idx.saturating_sub(1))
            .map(|message| message.id.as_str()),
        Some(boundary_to_id.as_str()),
        "compaction to_id must match the chosen resume-fit split boundary"
    );

    let mut final_compacted_delta_count = compacted_delta_count;

    if !compact_messages.is_empty() {
        // Count how many delta messages are actually in compact_messages
        // (excluding the compaction instruction/overlay at the end).
        let delta_only_count = compact_messages
            .iter()
            .filter(|m| {
                !m.is_compaction_overlay_message()
                    && !m.is_compact_summary()
                    && !m.is_request_layout_scaffolding_message()
            })
            .count();
        final_compacted_delta_count = delta_only_count;
    }

    if final_compacted_delta_count != compacted_delta_count {
        log::info!(
            "📐 Compaction payload shrunken, adjusting delta metadata: session={}, to_id={}, split_idx={}, compacted_delta_count: {} -> {} (resume boundary unchanged)",
            session_id,
            boundary_to_id,
            split_idx,
            compacted_delta_count,
            final_compacted_delta_count
        );
    }

    // Fitting can leave only prior summary + instruction (no new messages).
    // Prefer advancing the recovery ladder (e.g. DegradedTools) before treating
    // this as a hard no-op that skips the compaction LLM entirely.
    if should_noop_empty_compaction_delta(final_compacted_delta_count) {
        if !should_abort_empty_delta_as_noop(recovery_phase, retry_attempt) {
            return Err(format!(
                "empty_delta_after_fit: no new messages remain after payload fit \
                 (phase={:?}, retry_attempt={}); advancing recovery ladder",
                recovery_phase, retry_attempt
            ));
        }
        log::info!(
            "⏭️ Compaction prepare no-op (empty delta after fit): session={}, to_id={}, split_idx={}, reused_prior_summary={}, recovery_phase={:?}",
            session_id,
            boundary_to_id,
            split_idx,
            reused_prior_summary,
            recovery_phase
        );
        return Ok(None);
    }

    if retry_attempt > 0 {
        log::warn!(
            "🔧 Applying compaction retry budget: session={}, retry_attempt={}, safe_input_token_limit={}, measured_output_tokens_reserve={}, base_effective_input_budget={}, effective_input_token_limit={}",
            session_id,
            retry_attempt,
            safe_input_token_limit,
            measured_output_tokens_reserve,
            base_effective_input_budget,
            effective_input_token_limit
        );
    }
    if !matches!(recovery_phase, CompactionRecoveryPhase::CacheAligned) {
        log::warn!(
            "🩹 Applying compaction overflow recovery: session={}, recovery_phase={:?}, tools_degraded={}",
            session_id,
            recovery_phase,
            matches!(recovery_phase, CompactionRecoveryPhase::DegradedTools)
        );
    }

    Ok(Some(PreparedCompactionRequest {
        compact_event: CompactRequest {
            session_id: session_id.to_string(),
            session_name: session_name.to_string(),
            messages: compact_messages,
            to_id: boundary_to_id,
            compacted_delta_count: final_compacted_delta_count,
            parent_request: final_parent_request,
            resume_completion_after_compact,
        },
        started_at_ms,
        current_tail_id: messages.last().map(|message| message.id.clone()),
        compacted_delta_count: final_compacted_delta_count,
        reused_prior_summary,
    }))
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{active_with, init_settings_repository_for_test};
    use super::{prepare_compaction_request, PrepareCompactionRequestInput};
    use crate::agent::llm::types::CompactionParentRequest;
    use crate::agent::llm::{
        frozen_session_context_block_message, provider_uses_synthetic_session_context,
        SessionContextBlock, SessionContextEpochState,
    };
    use crate::agent::state::{build_test_session, CompactionRecoveryPhase};
    use crate::mcp::types::MCPContent;
    use crate::models::chat::{Message, MessageSource};

    fn prepare_test_message(id: &str, role: &str, text: &str, source: MessageSource) -> Message {
        Message {
            id: id.to_string(),
            session_id: "cache-aligned-session".to_string(),
            role: role.to_string(),
            content: vec![MCPContent::Text {
                text: text.to_string(),
            }],
            tool_calls: None,
            tool_call_id: None,
            is_streaming: None,
            thinking: None,
            thinking_signature: None,
            assistant_id: None,
            attachments: None,
            tool_use: None,
            usage: None,
            prompt_tokens: None,
            created_at: 1,
            updated_at: 1,
            source: Some(source),
            error: None,
            metadata: None,
        }
    }

    fn prepare_test_text(message: &Message) -> String {
        message
            .content
            .iter()
            .filter_map(|content| match content {
                MCPContent::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    // #3300: the compaction request must reuse the provider-cached prefix
    // byte-for-byte. A fresh volatile `<session-context>` may not be spliced
    // into the compacted prefix (synthetic SC providers) nor prepended to an
    // earlier real user message in place (Groq/Cerebras), and the parent's
    // system prompt must stay untouched.
    #[tokio::test]
    async fn compaction_prepare_never_injects_fresh_session_context() {
        let _guard = crate::state::lock_test_global_state().await;
        init_settings_repository_for_test().await;
        for provider in ["openai", "groq"] {
            let session = build_test_session("cache-aligned-session");
            let active = active_with(session);
            let messages = vec![
                prepare_test_message("u1", "user", "first request", MessageSource::Ui),
                prepare_test_message("a1", "assistant", "first reply", MessageSource::Assistant),
                prepare_test_message("u2", "user", "tail question", MessageSource::Ui),
            ];
            let parent = CompactionParentRequest {
                model: "gpt-5.4".to_string(),
                provider: provider.to_string(),
                system_prompt: Some("stable system prompt".to_string()),
                session_context: Some("VOLATILE-SC-MARKER".to_string()),
                available_tools: None,
            };

            let prepared = prepare_compaction_request(
                &active,
                PrepareCompactionRequestInput {
                    session_id: "cache-aligned-session",
                    session_name: "cache aligned",
                    messages: &messages,
                    // Residual tail: messages[2..] survives the compaction.
                    split_idx: 2,
                    measured_output_tokens_reserve: 0,
                    parent_request: Some(parent),
                    compact_context_record: None,
                    started_at_ms: 1,
                    resume_completion_after_compact: true,
                    recovery_phase: CompactionRecoveryPhase::CacheAligned,
                    retry_attempt: 0,
                },
            )
            .await
            .expect("prepare should succeed")
            .expect("payload should produce a prepared request");

            let compact = &prepared.compact_event.messages;
            assert!(
                compact
                    .iter()
                    .all(|message| !message.is_request_layout_scaffolding_message()),
                "{provider}: no synthetic session-context message may be spliced in"
            );
            assert!(
                compact
                    .iter()
                    .all(|message| !prepare_test_text(message).contains("VOLATILE-SC-MARKER")),
                "{provider}: no volatile session-context text may enter the payload"
            );
            // Earlier messages stay byte-identical to the cached turn N-1 prefix.
            assert_eq!(compact.first().map(|m| m.id.as_str()), Some("u1"));
            assert_eq!(prepare_test_text(compact.first().unwrap()), "first request");
            assert_eq!(compact.get(1).map(|m| m.id.as_str()), Some("a1"));
            // The compaction overlay stays last and the resume boundary is unchanged.
            assert!(compact.last().unwrap().is_compaction_overlay_message());
            assert_eq!(prepared.compact_event.to_id, "a1");
            let parent_out = prepared
                .compact_event
                .parent_request
                .as_ref()
                .expect("parent request should be preserved");
            assert_eq!(
                parent_out.system_prompt.as_deref(),
                Some("stable system prompt")
            );
        }
    }

    // #3384 acceptance 9: the epoch-frozen session-context blocks inside the
    // compacted range stay in the payload at the same places, byte-identical
    // to the last normal request, and no fresh SC is added. Non-synthetic
    // providers (Groq/Cerebras) keep a block-free payload.
    #[tokio::test]
    async fn compaction_prepare_restores_frozen_session_context_blocks_in_place() {
        let _guard = crate::state::lock_test_global_state().await;
        init_settings_repository_for_test().await;
        for provider in ["openai", "groq"] {
            let block = SessionContextBlock {
                id: format!("{provider}-session-context-a1-0"),
                anchor_message_id: "a1".to_string(),
                after_anchor: false,
                text: "<session-context>FROZEN-BLOCK-TEXT</session-context>".to_string(),
            };
            let session = build_test_session("cache-aligned-session");
            *session.session_context_epoch.write().await = Some(SessionContextEpochState {
                compact_record_id: None,
                sections: std::collections::BTreeMap::new(),
                blocks: vec![block.clone()],
            });
            let active = active_with(session);
            let messages = vec![
                prepare_test_message("u1", "user", "first request", MessageSource::Ui),
                prepare_test_message("a1", "assistant", "first reply", MessageSource::Assistant),
                prepare_test_message("u2", "user", "tail question", MessageSource::Ui),
            ];
            let parent = CompactionParentRequest {
                model: "gpt-5.4".to_string(),
                provider: provider.to_string(),
                system_prompt: Some("stable system prompt".to_string()),
                session_context: Some("VOLATILE-SC-MARKER".to_string()),
                available_tools: None,
            };

            let prepared = prepare_compaction_request(
                &active,
                PrepareCompactionRequestInput {
                    session_id: "cache-aligned-session",
                    session_name: "cache aligned",
                    messages: &messages,
                    // Residual tail: messages[2..] survives the compaction.
                    split_idx: 2,
                    measured_output_tokens_reserve: 0,
                    parent_request: Some(parent),
                    compact_context_record: None,
                    started_at_ms: 1,
                    resume_completion_after_compact: true,
                    recovery_phase: CompactionRecoveryPhase::CacheAligned,
                    retry_attempt: 0,
                },
            )
            .await
            .expect("prepare should succeed")
            .expect("payload should produce a prepared request");

            let compact = &prepared.compact_event.messages;
            assert!(
                compact
                    .iter()
                    .all(|message| !prepare_test_text(message).contains("VOLATILE-SC-MARKER")),
                "{provider}: no volatile session-context text may enter the payload"
            );
            let frozen_positions: Vec<usize> = compact
                .iter()
                .enumerate()
                .filter(|(_, message)| prepare_test_text(message).contains("FROZEN-BLOCK-TEXT"))
                .map(|(index, _)| index)
                .collect();
            if provider_uses_synthetic_session_context(provider) {
                assert_eq!(
                    frozen_positions.len(),
                    1,
                    "{provider}: exactly one frozen block in the payload"
                );
                let idx = frozen_positions[0];
                assert_eq!(
                    compact[idx + 1].id,
                    "a1",
                    "{provider}: the frozen block sits right before its anchor"
                );
                let expected =
                    frozen_session_context_block_message("cache-aligned-session", &block);
                assert_eq!(
                    compact[idx].id, expected.id,
                    "{provider}: the block keeps its frozen id"
                );
                assert_eq!(
                    prepare_test_text(&compact[idx]),
                    prepare_test_text(&expected),
                    "{provider}: the block text is byte-identical to the normal request's"
                );
            } else {
                assert!(
                    frozen_positions.is_empty(),
                    "{provider}: non-synthetic providers keep a block-free payload"
                );
            }
            assert!(compact.last().unwrap().is_compaction_overlay_message());
            assert_eq!(prepared.compact_event.to_id, "a1");
        }
    }
}
