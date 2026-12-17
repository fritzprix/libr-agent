#![allow(clippy::result_large_err)]

use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::AgentSession;
use crate::mcp::MCPServiceProxyManager;
use crate::models::chat::Message;
use crate::repositories::compact_context_repository::CompactContextRepository;
use crate::repositories::SessionStatus;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::agent::llm::completion::context::{
    load_context_management_settings_for_session, uses_compaction_strategy,
    ContextManagementSettings,
};
use crate::agent::llm::prompt::{build_session_system_prompt_split, SessionContextSections};
use crate::agent::llm::types::{
    AgentRuntimeError, AgentRuntimeErrorType, CompactionParentRequest, CompletionRequest,
};
use crate::agent::llm::SessionContextLayoutOutcome;

use super::compact::build_compact_summary_message_for_messages;
use super::context_selection::{
    resolve_preserved_calibration_ratio, trigger_preflight_compaction_for_messages_or_error,
};
use super::formatting::{merge_consecutive_user_messages, resolve_message_references};
use token_limit::check_token_limit;

mod token_limit;

struct SessionReadSnapshot {
    session_name: String,
    model: String,
    provider: String,
    agent_config: crate::agent::AgentConfig,
    messages: Vec<Message>,
}

struct PromptTokenCounts {
    system_prompt_tokens: usize,
    tools_tokens: usize,
}

/// Request LLM completion from frontend
///
/// Note: session_repo is passed through to handle_llm_response which uses it for status updates
pub async fn request_llm_completion(
    _session_repo: &Arc<dyn crate::repositories::SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: String,
) -> Result<(), AgentRuntimeError> {
    // 1. Validate session status before mutating pending state
    match validate_session_status(active_sessions, &session_id).await? {
        StatusCheckOutcome::Proceed => {}
        StatusCheckOutcome::Cancelled => {
            // #3354: the user cancelled between "status is Busy" and the LLM
            // request. The workflow already emitted
            // `WorkflowCompleted { reason: Cancelled }`; end as a normal
            // cancel ??no LLM turn, no `WorkflowError` ??and leave the pending
            // messages queued for the next run.
            log::info!(
                "Ending LLM request for cancelled session {} without starting a turn (#3354).",
                session_id
            );
            return Ok(());
        }
    }

    // 2. Drain pending messages only after the session is still eligible to run
    process_pending_messages(active_sessions, dispatcher, &session_id).await?;

    // 3. Snapshot session config/messages after pending messages have been integrated
    let snapshot = snapshot_session(active_sessions, &session_id).await?;

    // 4. Build system prompt. The hook-turn presence flows through the
    // sections themselves (`hook_turn`), so the flag is unused here (#3384).
    let (system_prompt, session_context_sections, _has_turn_hook_context) =
        build_system_prompt(active_sessions, proxy_manager, &session_id).await?;
    // The container renders to the same string the pre-container
    // `Option<String>` held; an empty render stays `None` (#3383). The
    // rendered string feeds the compaction parent request; the keyed
    // sections (not the string) drive the epoch layout (#3384).
    let session_context = session_context_sections.render_or_none();

    // 5. Collect tools
    let available_tools = crate::agent::tools::collect_available_tools(&session_id, proxy_manager)
        .await
        .ok();
    let tools_json = available_tools
        .as_ref()
        .map(|tools| serde_json::to_string(tools).unwrap_or_default());

    // 6. Message Normalization (References & Merging)
    let messages = resolve_message_references(
        snapshot.messages,
        &session_id,
        snapshot.agent_config.id.as_deref(),
    )
    .await;
    let normalized_messages = normalize_messages(messages, &session_id);

    // 7. Context Settings & Tokens (session maxInputContext override when present)
    let context_settings =
        load_context_management_settings_for_session(active_sessions, &session_id).await;
    let raw_messages = normalized_messages.clone();
    let measured_output_tokens_reserve =
        crate::agent::llm::token_utils::derive_measured_output_tokens_reserve(
            snapshot.agent_config.max_tokens,
        )
        .await;

    // 8. Inject Compact Summary
    let (messages_with_summary, compact_summary_injected) = inject_compact_summary(
        active_sessions,
        &session_id,
        normalized_messages.clone(),
        &context_settings.context_strategy,
    )
    .await?;

    // 9. Select Final Messages
    let final_messages =
        select_final_messages(messages_with_summary, &snapshot.provider, &context_settings);

    let compaction_parent_request = Some(CompactionParentRequest {
        model: snapshot.model.clone(),
        provider: snapshot.provider.clone(),
        system_prompt: system_prompt.clone(),
        session_context: session_context.clone(),
        available_tools: available_tools.clone(),
    });

    store_last_completion_request(active_sessions, &session_id, &compaction_parent_request).await;

    // 10. Check empty messages
    match check_empty_messages(
        &final_messages,
        active_sessions,
        dispatcher,
        &session_id,
        &snapshot.session_name,
        &context_settings,
        &normalized_messages,
        &compaction_parent_request,
        measured_output_tokens_reserve,
    )
    .await
    {
        Ok(()) => {}
        Err(e) => {
            if e.details.as_ref().and_then(|d| d.error_code.as_deref())
                == Some("COMPACTION_TRIGGERED_OK")
            {
                return Ok(());
            }
            return Err(e);
        }
    }

    let (previous_epoch, compact_record_id) = {
        let active = active_sessions.read().await;
        match active.get(&session_id) {
            Some(session) => (
                session.session_context_epoch.read().await.clone(),
                session
                    .compact_context
                    .read()
                    .await
                    .as_ref()
                    .map(|record| record.id.clone()),
            ),
            None => (None, None),
        }
    };

    let (request_layout, layout_outcome) = crate::agent::llm::build_request_layout_with_epoch_state(
        &snapshot.provider,
        &session_id,
        system_prompt,
        crate::agent::llm::SessionContextLayoutInput {
            sections: session_context_sections,
            compact_record_id,
            epoch: previous_epoch,
        },
        final_messages,
    );

    let token_counts = compute_prompt_tokens(&request_layout.system_prompt, &tools_json);
    let system_prompt_tokens = token_counts.system_prompt_tokens;
    let tools_tokens = token_counts.tools_tokens;
    let preserved_calibration_ratio = resolve_preserved_calibration_ratio(
        &raw_messages,
        &request_layout.messages,
        system_prompt_tokens,
        tools_tokens,
        &snapshot.provider,
    );

    // 11. Check token limit and trigger preflight compaction or fail explicitly
    let gate_result = check_token_limit(
        request_layout.messages,
        active_sessions,
        dispatcher,
        &session_id,
        &snapshot.session_name,
        &context_settings,
        system_prompt_tokens,
        tools_tokens,
        preserved_calibration_ratio,
        compact_summary_injected,
        &normalized_messages,
        compaction_parent_request,
        measured_output_tokens_reserve,
    )
    .await;

    // 12. Persist this turn's session state only when the gate committed the
    // request for dispatch: a preflight-blocked turn returns here without
    // touching `session_context_epoch` (#3300 AC1).
    let Some(final_messages) = commit_turn_state_after_dispatch_gate(
        active_sessions,
        &session_id,
        &layout_outcome,
        gate_result,
    )
    .await?
    else {
        return Ok(());
    };
    log::info!(
        "?㎥ Session-context epoch layout: session={}, new_epoch={}, sc_blocks={}, sc_tokens_total={}, sc_tokens_added={}",
        session_id,
        layout_outcome.new_epoch,
        layout_outcome.block_count,
        layout_outcome.sc_tokens_total,
        layout_outcome.sc_tokens_added
    );

    // 13. Generate ID & Emit Request
    let response_message_id = generate_response_message_id(active_sessions, &session_id).await;

    let request = CompletionRequest {
        session_id: session_id.clone(),
        response_message_id,
        messages: final_messages,
        model: snapshot.model,
        provider: snapshot.provider,
        system_prompt: request_layout.system_prompt,
        max_tokens: snapshot.agent_config.max_tokens,
        available_tools,
    };

    // Every LLM request is answered by the in-process Rust executor (#3094,
    // #2788): a provider the executor does not support fails with a clear
    // error here.
    crate::agent::llm::rust_executor::dispatch_completion(
        &request,
        crate::agent::llm::rust_executor::channel_manager_sink,
    )
    .await
    .map_err(|e| *e)?;
    Ok(())
}

// ============================================================================
// Section: Orchestration Helpers
// ============================================================================

/// Persists a turn's session state after the dispatch gate passed (#3300 AC1).
///
/// `gate_result` is the preflight token-limit outcome. A turn blocked by
/// preflight compaction (`COMPACTION_TRIGGERED_OK`) or any other gate error
/// never reaches the commit: the provider never cached that turn's context,
/// so `session_context_epoch` must keep pointing at the last request actually
/// sent. On `Ok`, the committed messages are returned for dispatch and the
/// session-context epoch state advances to this turn's layout outcome.
async fn commit_turn_state_after_dispatch_gate(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    layout_outcome: &SessionContextLayoutOutcome,
    gate_result: Result<Vec<Message>, AgentRuntimeError>,
) -> Result<Option<Vec<Message>>, AgentRuntimeError> {
    let committed_messages = match gate_result {
        Ok(msgs) => msgs,
        Err(e) => {
            if e.details.as_ref().and_then(|d| d.error_code.as_deref())
                == Some("COMPACTION_TRIGGERED_OK")
            {
                return Ok(None);
            }
            return Err(e);
        }
    };

    // One lock acquisition for both adjacent session-state updates.
    let active = active_sessions.read().await;
    if let Some(session) = active.get(session_id) {
        *session.last_submitted_input_message_id.write().await =
            crate::agent::llm::select_last_submitted_input_message_id(&committed_messages);
        *session.session_context_epoch.write().await = Some(layout_outcome.next_state.clone());
    }
    Ok(Some(committed_messages))
}

async fn process_pending_messages(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
) -> Result<(), AgentRuntimeError> {
    match crate::agent::pending_queue::claim_all_pending_messages(
        active_sessions,
        dispatcher,
        session_id,
    )
    .await
    {
        Ok(messages) if !messages.is_empty() => {
            let claimed_ids: Vec<&str> = messages.iter().map(|msg| msg.id.as_str()).collect();
            log::info!(
                "Claimed {} pending message(s) for session {}: {:?}",
                messages.len(),
                session_id,
                claimed_ids
            );
            Ok(())
        }
        Ok(_) => Ok(()),
        Err(e) => {
            log::error!(
                "Failed to claim pending message for session {}: {}",
                session_id,
                e
            );
            Err(
                AgentRuntimeError::new(AgentRuntimeErrorType::AiServiceError, e)
                    .with_code("CLAIM_PENDING_MESSAGE_FAILED"),
            )
        }
    }
}

/// Outcome of the pre-request session status check (#3354).
#[derive(Debug, PartialEq, Eq)]
enum StatusCheckOutcome {
    /// `Busy` with no cancel signal: start the LLM request.
    Proceed,
    /// A cancel signal is present, or the session is `Paused` as a cancel
    /// leaves it: end the turn quietly.
    Cancelled,
}

async fn validate_session_status(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> Result<StatusCheckOutcome, AgentRuntimeError> {
    let sessions = active_sessions.read().await;
    let session = sessions.get(session_id).ok_or_else(|| {
        AgentRuntimeError::new(
            AgentRuntimeErrorType::AiServiceError,
            format!("Session not found: {}", session_id),
        )
        .with_code("SESSION_NOT_FOUND")
    })?;

    // Check the cancel signals before the "not Busy" error: after a cancel the
    // session is `Paused` (no open tool batch) or `Idle` (after `/clear`), and
    // a `WorkflowError` for that would show an error banner for a normal
    // cancel (#3354).
    if session.cancel_pending.load(Ordering::SeqCst)
        || session.cancellation_token.is_cancelled()
        || session.metadata.status == SessionStatus::Paused
    {
        return Ok(StatusCheckOutcome::Cancelled);
    }

    if session.metadata.status != SessionStatus::Busy {
        log::info!(
            "Rejecting LLM request for session {} (status: {:?}, cancel_pending={}, is_cancelled={})",
            session_id,
            session.metadata.status,
            session.cancel_pending.load(Ordering::SeqCst),
            session.cancellation_token.is_cancelled()
        );
        return Err(AgentRuntimeError::new(
            AgentRuntimeErrorType::AiServiceError,
            format!(
                "Cannot request LLM completion: session status is {:?}",
                session.metadata.status
            ),
        )
        .with_code("INVALID_SESSION_STATUS"));
    }

    Ok(StatusCheckOutcome::Proceed)
}

async fn snapshot_session(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> Result<SessionReadSnapshot, AgentRuntimeError> {
    let sessions = active_sessions.read().await;
    let session = sessions.get(session_id).ok_or_else(|| {
        AgentRuntimeError::new(
            AgentRuntimeErrorType::AiServiceError,
            format!("Session not found: {}", session_id),
        )
        .with_code("SESSION_NOT_FOUND")
    })?;

    let mut agent_config = crate::agent::resolve_agent_config(&session.metadata)
        .await
        .map_err(|e| {
            AgentRuntimeError::new(
                AgentRuntimeErrorType::AiServiceError,
                format!("Invalid agent config: {}", e),
            )
            .with_code("INVALID_AGENT_CONFIG")
        })?;
    // Per-run max-output-tokens override (#3342): the assistant row stays the
    // SSOT; a session-scoped override only shapes this request's config.
    crate::agent::apply_session_max_output_tokens_override(
        &mut agent_config,
        session.max_output_tokens_override,
    );

    let messages = session
        .messages
        .read()
        .await
        .iter()
        // Transient recovery notes stay hidden, but crash-recovery tombstones
        // (`role == "tool"`) must reach the model: they close an orphaned tool
        // call, so the chain stays paired instead of ending the request on an
        // empty assistant turn (#3546).
        .filter(|m| m.is_llm_history_message())
        .cloned()
        .collect::<Vec<_>>();

    let session_name = session
        .metadata
        .name
        .clone()
        .unwrap_or_else(|| session_id.chars().take(8).collect::<String>());

    log::info!(
        "?봽 Message stack for LLM request: session={}, count={}, first_msg_id={}, last_msg_id={}",
        session_id,
        messages.len(),
        messages.first().map(|m| m.id.as_str()).unwrap_or("none"),
        messages.last().map(|m| m.id.as_str()).unwrap_or("none")
    );

    Ok(SessionReadSnapshot {
        session_name,
        model: session.metadata.model.clone(),
        provider: session.metadata.provider.clone(),
        agent_config,
        messages,
    })
}

async fn build_system_prompt(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    session_id: &str,
) -> Result<(Option<String>, SessionContextSections, bool), AgentRuntimeError> {
    let split =
        build_session_system_prompt_split(active_sessions, proxy_manager, session_id).await?;
    Ok((
        Some(split.stable_prompt),
        split.session_context,
        split.has_turn_hook_context,
    ))
}

fn normalize_messages(messages: Vec<Message>, session_id: &str) -> Vec<Message> {
    let raw_message_count = messages.len();
    let merged_messages = merge_consecutive_user_messages(messages);
    let merged_message_count = merged_messages.len();
    let cleaned =
        crate::agent::llm::context_selector::remove_incomplete_tool_chains(merged_messages);

    log::info!(
        "?㎟ Prompt message normalization: session={}, raw={}, merged={}, cleaned={}",
        session_id,
        raw_message_count,
        merged_message_count,
        cleaned.len()
    );
    cleaned
}

fn compute_prompt_tokens(
    system_prompt: &Option<String>,
    tools_json: &Option<String>,
) -> PromptTokenCounts {
    let system_prompt_tokens = system_prompt
        .as_ref()
        .map(|prompt| crate::agent::llm::token_utils::estimate_text_tokens(prompt))
        .unwrap_or(0);

    let tools_tokens = tools_json
        .as_ref()
        .map(|json| crate::agent::llm::token_utils::estimate_text_tokens(json))
        .unwrap_or(0);

    PromptTokenCounts {
        system_prompt_tokens,
        tools_tokens,
    }
}

async fn inject_compact_summary(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    messages: Vec<Message>,
    context_strategy: &str,
) -> Result<(Vec<Message>, bool), AgentRuntimeError> {
    let compact_context_arc = {
        let active = active_sessions.read().await;
        let session = active.get(session_id).ok_or_else(|| {
            AgentRuntimeError::new(
                AgentRuntimeErrorType::AiServiceError,
                format!("Session not found: {}", session_id),
            )
            .with_code("SESSION_NOT_FOUND")
        })?;
        session.compact_context.clone()
    };

    let compact_record = compact_context_arc.read().await.clone();
    if let Some(record) = compact_record {
        if !uses_compaction_strategy(context_strategy) {
            *compact_context_arc.write().await = None;
            let compact_repo = crate::state::get_compact_context_repository();
            if let Err(e) = compact_repo.delete_by_session_id(session_id).await {
                log::warn!(
                    "?좑툘 Failed to delete compact cache while strategy={} for session {}: {}",
                    context_strategy,
                    session_id,
                    e
                );
            }
            log::info!(
                "?첒 Ignored and cleared stale compact cache because strategy={} for session {}",
                context_strategy,
                session_id
            );
            Ok((messages, false))
        } else if let Some(to_idx) = messages.iter().position(|m| m.id == record.to_id) {
            let now_ms = chrono::Utc::now().timestamp_millis();
            let summary_msg = build_compact_summary_message_for_messages(
                session_id,
                &record.summary,
                &messages[..=to_idx],
                now_ms,
            );
            let summary_tokens = crate::agent::llm::token_utils::estimate_tokens_bpe(&summary_msg);
            let tail = messages[(to_idx + 1)..].to_vec();
            let tail_tokens: usize = tail
                .iter()
                .map(crate::agent::llm::token_utils::estimate_tokens_bpe)
                .sum();
            log::info!(
                "?벀 Injected compact summary: session={}, toId={}, tail_count={}, summary_tokens={}, tail_tokens={}",
                session_id,
                record.to_id,
                tail.len(),
                summary_tokens,
                tail_tokens
            );
            Ok(([vec![summary_msg], tail].concat(), true))
        } else {
            *compact_context_arc.write().await = None;
            let compact_repo = crate::state::get_compact_context_repository();
            if let Err(e) = compact_repo.delete_by_session_id(session_id).await {
                log::warn!(
                    "?좑툘 Failed to delete stale compact cache for session {}: {}",
                    session_id,
                    e
                );
            }
            log::warn!(
                "?좑툘 Compact cache stale (toId not found), invalidated + deleted: session={}",
                session_id
            );
            Ok((messages, false))
        }
    } else {
        Ok((messages, false))
    }
}

fn select_final_messages(
    messages: Vec<Message>,
    provider: &str,
    context_settings: &ContextManagementSettings,
) -> Vec<Message> {
    if uses_compaction_strategy(&context_settings.context_strategy) {
        messages
    } else {
        crate::agent::llm::context_selector::select_recent_messages_fifo(
            &messages,
            provider,
            context_settings.window_size,
            if provider == "gemini" {
                100
            } else {
                context_settings.tool_call_group_visible_count
            },
        )
    }
}

async fn store_last_completion_request(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    request: &Option<CompactionParentRequest>,
) {
    let active = active_sessions.read().await;
    if let Some(session) = active.get(session_id) {
        let mut last_completion_request = session.last_completion_request.write().await;
        *last_completion_request = request.clone();
    }
}

#[allow(clippy::too_many_arguments)]
async fn check_empty_messages(
    final_messages: &[Message],
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    session_name: &str,
    context_settings: &ContextManagementSettings,
    normalized_messages: &[Message],
    compaction_parent_request: &Option<CompactionParentRequest>,
    measured_output_tokens_reserve: usize,
) -> Result<(), AgentRuntimeError> {
    if !final_messages.is_empty() {
        return Ok(());
    }

    if uses_compaction_strategy(&context_settings.context_strategy)
        && trigger_preflight_compaction_for_messages_or_error(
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

    let message = if uses_compaction_strategy(&context_settings.context_strategy) {
        "No messages fit within the effective context window. Increase the context limit or reduce the pinned/latest message size and retry."
    } else {
        "No messages survived sliding-window FIFO selection. Increase the message window size and retry."
    };

    Err(
        AgentRuntimeError::new(AgentRuntimeErrorType::EmptySelectionError, message)
            .with_code("EMPTY_MESSAGE_SELECTION"),
    )
}

async fn generate_response_message_id(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> String {
    let response_message_id = cuid2::create_id();
    let active = active_sessions.read().await;
    if let Some(session) = active.get(session_id) {
        let mut expected_id = session.expected_response_id.write().await;
        *expected_id = Some(response_message_id.clone());
    }
    response_message_id
}

// ============================================================================
// Section: Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::{
        commit_turn_state_after_dispatch_gate, validate_session_status, StatusCheckOutcome,
    };
    use crate::agent::llm::types::{AgentRuntimeError, AgentRuntimeErrorType};
    use crate::agent::state::{build_test_session, AgentSession};
    use crate::models::chat::Message;
    use crate::repositories::SessionStatus;
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    fn active_with(session: AgentSession) -> Arc<RwLock<HashMap<String, AgentSession>>> {
        let mut map = HashMap::new();
        map.insert(session.metadata.id.clone(), session);
        Arc::new(RwLock::new(map))
    }

    /// The epoch state the provider cached on turn N-1: a frozen block on
    /// `user-n` and a `planning` baseline, so a blocked-path assertion on
    /// "unchanged" state is a real one.
    fn stored_epoch_state() -> crate::agent::llm::SessionContextEpochState {
        crate::agent::llm::SessionContextEpochState {
            compact_record_id: None,
            sections: std::collections::BTreeMap::from([(
                "planning".to_string(),
                "CACHED-TURN-N-1".to_string(),
            )]),
            blocks: vec![crate::agent::llm::SessionContextBlock {
                id: "openai-session-context-user-n-0".to_string(),
                anchor_message_id: "user-n".to_string(),
                after_anchor: false,
                text: "<session-context>CACHED-BLOCK</session-context>".to_string(),
            }],
        }
    }

    async fn stored_session() -> Arc<RwLock<HashMap<String, AgentSession>>> {
        let session = build_test_session("ac1-session");
        *session.session_context_epoch.write().await = Some(stored_epoch_state());
        active_with(session)
    }

    fn turn_n_messages() -> Vec<Message> {
        let mut message = Message::new_user_message(
            "ac1-session".to_string(),
            "turn N question".to_string(),
            None,
            None,
        );
        message.id = "user-n".to_string();
        vec![message]
    }

    /// The real layout pass for turn N: the `planning` section changed, so
    /// `next_state` is the epoch state a committed turn would persist over
    /// the cached turn N-1 state (one frozen block plus one new delta block).
    fn turn_n_layout_outcome() -> crate::agent::llm::SessionContextLayoutOutcome {
        let input = crate::agent::llm::SessionContextLayoutInput {
            sections: crate::agent::llm::SessionContextSections {
                context_providers: Some(crate::agent::llm::SessionContextSection {
                    key: "planning".to_string(),
                    text: "TURN-N-SESSION-CONTEXT".to_string(),
                }),
                ..Default::default()
            },
            compact_record_id: None,
            epoch: Some(stored_epoch_state()),
        };
        let (_layout, outcome) = crate::agent::llm::build_request_layout_with_epoch_state(
            "openai",
            "ac1-session",
            Some("stable system prompt".to_string()),
            input,
            turn_n_messages(),
        );
        outcome
    }

    /// #3300 AC1 / #3384 acceptance 11: a turn blocked by the preflight token
    /// gate (compaction triggered) must not mutate the stored epoch state ??    /// the provider never cached that turn's context. Runs the real
    /// commit-after-gate production function with the real turn-N layout
    /// outcome and the real gate error shape (`token_limit.rs` returns
    /// `COMPACTION_TRIGGERED_OK` when preflight compaction was queued).
    #[tokio::test]
    async fn preflight_blocked_turn_does_not_mutate_the_stored_epoch_state() {
        let active = stored_session().await;
        let outcome = turn_n_layout_outcome();
        assert_ne!(
            outcome.next_state,
            stored_epoch_state(),
            "the turn-N layout must propose an epoch state different from the stored one"
        );

        let blocked = AgentRuntimeError::new(
            AgentRuntimeErrorType::AiServiceError,
            "Compaction triggered",
        )
        .with_code("COMPACTION_TRIGGERED_OK");

        let committed =
            commit_turn_state_after_dispatch_gate(&active, "ac1-session", &outcome, Err(blocked))
                .await
                .expect("a blocked turn is an expected early return, not an error");
        assert!(
            committed.is_none(),
            "a blocked turn commits nothing for dispatch"
        );

        let active = active.read().await;
        let session = active.get("ac1-session").expect("session");
        assert_eq!(
            session.session_context_epoch.read().await.clone(),
            Some(stored_epoch_state()),
            "preflight-blocked turn must not mutate the stored epoch state"
        );
    }

    /// Control: the same stored state through a passing gate commits the turn
    /// and advances the epoch state to the layout outcome ??the commit
    /// function is not a no-op.
    #[tokio::test]
    async fn committed_turn_persists_the_layout_epoch_state() {
        let active = stored_session().await;
        let outcome = turn_n_layout_outcome();
        let messages = turn_n_messages();
        let expected_id = messages[0].id.clone();

        let committed =
            commit_turn_state_after_dispatch_gate(&active, "ac1-session", &outcome, Ok(messages))
                .await
                .expect("gate Ok")
                .expect("gate Ok commits the messages for dispatch");
        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0].id, expected_id);

        let active = active.read().await;
        let session = active.get("ac1-session").expect("session");
        assert_eq!(
            session.session_context_epoch.read().await.clone(),
            Some(outcome.next_state.clone()),
            "the committed turn persists the layout's epoch state"
        );
    }

    /// #3342: the per-run max-output-tokens override must reach the config
    /// snapshot that `CompletionRequest.max_tokens` is built from
    /// (`snapshot.agent_config.max_tokens`), without touching the assistant row.
    #[tokio::test]
    async fn session_max_output_tokens_override_reaches_the_request_config() {
        let _guard = crate::state::lock_test_global_state().await;
        use crate::repositories::assistant_repository::AssistantRepository;
        use sea_orm_migration::MigratorTrait;
        crate::lifecycle::database::register_sqlite_vec();
        let db = sea_orm::Database::connect("sqlite::memory:")
            .await
            .expect("memory db");
        crate::migration::Migrator::up(&db, None)
            .await
            .expect("migrations");
        crate::state::set_assistant_repository(
            crate::repositories::assistant_repository::SqliteAssistantRepository::new(db),
        );
        crate::state::get_assistant_repository()
            .create_assistant(
                "llm-limits-assistant".to_string(),
                "limits".to_string(),
                serde_json::json!({ "systemPrompt": "test", "maxTokens": 8192 }).to_string(),
            )
            .await
            .unwrap();

        let active_with_override = |override_tokens: Option<u32>| {
            let mut session = build_test_session("llm-limits-session");
            session.metadata.assistant_id = Some("llm-limits-assistant".to_string());
            session.max_output_tokens_override = override_tokens;
            active_with(session)
        };

        let without = super::snapshot_session(&active_with_override(None), "llm-limits-session")
            .await
            .expect("snapshot without override");
        assert_eq!(without.agent_config.max_tokens, Some(8192));

        let with =
            super::snapshot_session(&active_with_override(Some(32_000)), "llm-limits-session")
                .await
                .expect("snapshot with override");
        assert_eq!(
            with.agent_config.max_tokens,
            Some(32_000),
            "the override must replace the assistant's max_tokens in the request config"
        );

        // The assistant row is the SSOT and stays untouched: a fresh snapshot
        // without the override still reads the stored value.
        let after = super::snapshot_session(&active_with_override(None), "llm-limits-session")
            .await
            .expect("snapshot after override");
        assert_eq!(after.agent_config.max_tokens, Some(8192));
    }

    /// #3354: a cancel that lands between "status is Busy" and the LLM request
    /// must report `Cancelled` so `request_llm_completion` ends quietly instead
    /// of returning an `INVALID_SESSION_STATUS` error that settles the session
    /// as `Error` and shows an error banner for a normal cancel.
    #[tokio::test]
    async fn validate_status_reports_cancelled_for_paused_session() {
        let mut session = build_test_session("s3354-paused");
        session.metadata.status = SessionStatus::Paused;

        let outcome = validate_session_status(&active_with(session), "s3354-paused")
            .await
            .expect("a paused session is an outcome, not an error");
        assert_eq!(outcome, StatusCheckOutcome::Cancelled);
    }

    #[tokio::test]
    async fn validate_status_reports_cancelled_for_busy_session_with_cancel_pending() {
        let session = build_test_session("s3354-pending");
        session.cancel_pending.store(true, Ordering::SeqCst);

        let outcome = validate_session_status(&active_with(session), "s3354-pending")
            .await
            .expect("cancel_pending is an outcome, not an error");
        assert_eq!(outcome, StatusCheckOutcome::Cancelled);
    }

    #[tokio::test]
    async fn validate_status_reports_cancelled_for_busy_session_with_cancelled_token() {
        let session = build_test_session("s3354-token");
        session.cancellation_token.cancel();

        let outcome = validate_session_status(&active_with(session), "s3354-token")
            .await
            .expect("a cancelled token is an outcome, not an error");
        assert_eq!(outcome, StatusCheckOutcome::Cancelled);
    }

    /// After `/clear` the session is `Idle` with a cancelled token: the cancel
    /// signals are checked before the "status is not Busy" error, so this ends
    /// quietly instead of erroring.
    #[tokio::test]
    async fn validate_status_reports_cancelled_for_idle_session_with_cancelled_token() {
        let mut session = build_test_session("s3354-cleared");
        session.metadata.status = SessionStatus::Idle;
        session.cancellation_token.cancel();

        let outcome = validate_session_status(&active_with(session), "s3354-cleared")
            .await
            .expect("a cancelled token is an outcome even when Idle, not an error");
        assert_eq!(outcome, StatusCheckOutcome::Cancelled);
    }

    #[tokio::test]
    async fn validate_status_rejects_idle_session_without_cancel_signal() {
        let mut session = build_test_session("s3354-idle");
        session.metadata.status = SessionStatus::Idle;

        let error = validate_session_status(&active_with(session), "s3354-idle")
            .await
            .expect_err("an Idle session without a cancel signal is a real error");
        assert_eq!(
            error
                .details
                .as_ref()
                .and_then(|details| details.error_code.as_deref()),
            Some("INVALID_SESSION_STATUS")
        );
        assert_eq!(
            error.display_message,
            "Cannot request LLM completion: session status is Idle"
        );
    }

    #[tokio::test]
    async fn validate_status_rejects_missing_session() {
        let active = active_with(build_test_session("s3354-present"));

        let error = validate_session_status(&active, "s3354-absent")
            .await
            .expect_err("a missing session is a real error");
        assert_eq!(
            error
                .details
                .as_ref()
                .and_then(|details| details.error_code.as_deref()),
            Some("SESSION_NOT_FOUND")
        );
    }
    /// #3546: a crash-recovery tombstone must reach the model and keep the
    /// orphaned tool call paired, while the transient recovery note stays
    /// hidden. Runs the real `snapshot_session`, the real
    /// `normalize_request_messages` (merge + `remove_incomplete_tool_chains`)
    /// and the real request layout, so the assertion is on the request the
    /// provider would receive: it must not end on an empty assistant turn.
    #[tokio::test]
    async fn a_crash_tombstone_reaches_the_request_and_keeps_the_chain_paired() {
        use crate::agent::types::{ToolCall, ToolCallFunction};
        use crate::models::chat::MessageSource;
        use crate::repositories::assistant_repository::AssistantRepository;
        use sea_orm_migration::MigratorTrait;

        let _guard = crate::state::lock_test_global_state().await;
        crate::lifecycle::database::register_sqlite_vec();
        let db = sea_orm::Database::connect("sqlite::memory:")
            .await
            .expect("memory db");
        crate::migration::Migrator::up(&db, None)
            .await
            .expect("migrations");
        crate::state::set_assistant_repository(
            crate::repositories::assistant_repository::SqliteAssistantRepository::new(db),
        );
        crate::state::get_assistant_repository()
            .create_assistant(
                "recovery-assistant".to_string(),
                "recovery".to_string(),
                serde_json::json!({ "systemPrompt": "test" }).to_string(),
            )
            .await
            .unwrap();

        let mut user =
            Message::new_user_message("s3546".to_string(), "run the build".to_string(), None, None);
        user.id = "user-1".to_string();

        let mut assistant_turn =
            Message::new_user_message("s3546".to_string(), String::new(), None, None);
        assistant_turn.id = "assistant-1".to_string();
        assistant_turn.role = "assistant".to_string();
        assistant_turn.tool_calls = Some(vec![ToolCall {
            id: "call-1".to_string(),
            r#type: "function".to_string(),
            function: ToolCallFunction {
                name: "workspace__runPowerShell".to_string(),
                arguments: "{}".to_string(),
            },
        }]);

        let mut tombstone = Message::new_user_message(
            "s3546".to_string(),
            "[system] Tool call did not complete (session recovered after crash.).".to_string(),
            Some(MessageSource::Recovery),
            None,
        );
        tombstone.id = "tombstone".to_string();
        tombstone.role = "tool".to_string();
        tombstone.tool_call_id = Some("call-1".to_string());

        let mut note = Message::new_user_message(
            "s3546".to_string(),
            "Session recovered after a crash.".to_string(),
            Some(MessageSource::Recovery),
            None,
        );
        note.id = "recovery-note".to_string();

        let mut session = build_test_session("s3546");
        session.metadata.assistant_id = Some("recovery-assistant".to_string());
        *session.messages.write().await = vec![user, assistant_turn, tombstone, note];

        let snapshot = super::snapshot_session(&active_with(session), "s3546")
            .await
            .expect("the snapshot reads the stored history");
        let snapshot_ids: Vec<&str> = snapshot
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect();
        assert_eq!(
            snapshot_ids,
            vec!["user-1", "assistant-1", "tombstone"],
            "the tombstone stays in the snapshot and the transient note does not"
        );

        let layout = crate::agent::llm::build_request_layout(
            "openai",
            "s3546",
            None,
            None,
            crate::agent::llm::completion::request::formatting::normalize_request_messages(
                snapshot.messages,
            ),
        );
        let request_ids: Vec<&str> = layout
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect();
        assert!(
            request_ids.contains(&"tombstone"),
            "the request must carry the tombstone, got {request_ids:?}"
        );
        assert!(
            !request_ids.contains(&"recovery-note"),
            "the transient recovery note must stay out of the request"
        );

        let last = layout.messages.last().expect("a non-empty request");
        assert_eq!(
            (last.id.as_str(), last.role.as_str()),
            ("tombstone", "tool"),
            "the request ends on the tool result that closes the chain, not on an empty assistant turn"
        );

        let assistant = layout
            .messages
            .iter()
            .find(|message| message.id == "assistant-1")
            .expect("the assistant turn survives");
        assert_eq!(
            assistant.tool_calls.as_ref().map(|calls| calls.len()),
            Some(1),
            "the assistant turn keeps its tool call, now paired with the tombstone"
        );
    }
}
