use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::AgentSession;
use crate::agent::tauri_events::TauriEventDispatcher;
use crate::agent::types::ToolCall;
use crate::mcp::MCPServiceProxyManager;
use crate::models::chat::Message;
use crate::repositories::{SessionRepository, SessionStatus};
use std::collections::HashMap;
use std::sync::Arc;
use tauri::AppHandle;
use tokio::sync::RwLock;

use super::response_admission;
use super::response_circuit_breaker;
use super::response_display;
use super::response_persist::{
    assistant_message_has_only_ui_tool_calls, cache_assistant_message, extract_prompt_tokens,
    persist_assistant_message_to_db, persist_prompt_token_checkpoint,
};
use super::response_recovery::{
    recover_malformed_tool_markup, reset_streaming_recovery_retry_counts,
};
use super::tool_execution;
use crate::agent::llm::assistant_message_shape::inspect_assistant_message_shape;
use crate::agent::llm::types::{AgentRuntimeError, AgentRuntimeErrorType};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlmErrorHandlingOutcome {
    RecoveredByCompaction,
    FinalizedWorkflowError,
}

pub fn completion_result_from_error_handling_outcome(
    outcome: LlmErrorHandlingOutcome,
    error: AgentRuntimeError,
) -> Result<(), String> {
    match outcome {
        LlmErrorHandlingOutcome::RecoveredByCompaction => Ok(()),
        LlmErrorHandlingOutcome::FinalizedWorkflowError => Err(error.into()),
    }
}

async fn initialize_pending_execution(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    assistant_message_id: &str,
    tool_calls: &[ToolCall],
) {
    let mut active = active_sessions.write().await;
    if let Some(session) = active.get_mut(session_id) {
        let expected_tool_call_ids: std::collections::HashSet<String> =
            tool_calls.iter().map(|tc| tc.id.clone()).collect();
        session.pending_execution = Some(crate::agent::state::PendingToolExecution {
            message_id: assistant_message_id.to_string(),
            total_expected: tool_calls.len(),
            tool_names: tool_calls
                .iter()
                .map(|tc| (tc.id.clone(), tc.function.name.clone()))
                .collect(),
            expected_tool_call_ids,
            completed_tool_call_ids: std::collections::HashSet::new(),
            deferred_history_append: Vec::new(),
        });
    }
}

pub async fn initialize_pending_execution_for_testing(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    assistant_message_id: &str,
    tool_calls: &[ToolCall],
) {
    initialize_pending_execution(
        active_sessions,
        session_id,
        assistant_message_id,
        tool_calls,
    )
    .await;
}

/// Request a new completion after a reply with invalid tool-call arguments was
/// discarded. The reply was not cached, emitted, or persisted.
#[allow(clippy::too_many_arguments)]
async fn resample_after_invalid_tool_args(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    app_handle: &AppHandle,
    session_id: &str,
    tool_name: &str,
    attempt: u32,
    max_resamples: u32,
) -> Result<(), String> {
    {
        let active = active_sessions.read().await;
        let Some(session) = active.get(session_id) else {
            return Err(format!("Session not found: {}", session_id));
        };
        if session.cancellation_token.is_cancelled() {
            log::info!(
                "Workflow was cancelled for session {}. Discarding the reply with invalid tool-call arguments without a resample.",
                session_id
            );
            return Ok(());
        }
    }

    log::warn!(
        "Resampling session {} after invalid tool-call arguments for {} ({}/{})",
        session_id,
        crate::agent::llm::circuit_breaker::sanitize_circuit_breaker_log_tool_name(tool_name),
        attempt,
        max_resamples
    );

    crate::agent::llm::request_llm_completion_with_recovery(
        session_repo,
        active_sessions,
        proxy_manager,
        app_handle,
        session_id.to_string(),
    )
    .await
    .map_err(|error| {
        format!(
            "Failed to request LLM completion after invalid tool-call arguments: {}",
            error
        )
    })
}

/// True when a reply that duplicates the last cached message must still be
/// processed (#2967): the session is Busy and no tool execution is pending, so
/// this reply is the only thing that can settle the turn. The resample case
/// lands here — the discarded invalid reply cached nothing — and dropping the
/// matching reply would leave the session busy forever.
async fn busy_session_awaits_reply(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> bool {
    let sessions = active_sessions.read().await;
    sessions.get(session_id).is_some_and(|session| {
        session.metadata.status == SessionStatus::Busy && session.pending_execution.is_none()
    })
}

/// Transition an Idle/Paused session into Busy for a frontend-initiated tool
/// entry (e.g. `handleUserToolCall`, `resumeCircuitBreak`): clears any stale
/// cancel-pending flag, begins a fresh workflow execution id so tool batches
/// do not carry a pre-terminate id (#3131 G2.1), sets status to `Busy`, and
/// emits `WorkflowStarted`.
pub async fn enter_idle_tool_execution_with_dispatcher(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
) -> Result<u64, String> {
    response_admission::clear_cancel_pending_flag(active_sessions, session_id).await;

    let execution = crate::agent::workflow::start::begin_workflow_execution(
        active_sessions,
        proxy_manager,
        session_id,
    )
    .await;

    crate::agent::lifecycle::update_session_status_with_dispatcher(
        session_repo,
        active_sessions,
        dispatcher,
        session_id,
        SessionStatus::Busy,
    )
    .await?;

    let event = crate::agent::events::AgentEvent::WorkflowStarted {
        session_id: session_id.to_string(),
    };
    dispatcher
        .emit_agent_event(event)
        .map_err(|e| format!("Failed to emit WorkflowStarted event: {}", e))?;

    Ok(execution)
}

/// Handle an LLM response from the frontend
pub async fn handle_llm_response<R: tauri::Runtime>(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    app_handle: &AppHandle<R>,
    session_id: String,
    mut assistant_message: Message,
) -> Result<(), String> {
    // Cold open (app restart → agent_open_session) activates the session without
    // hydrating the in-memory message cache. UI tool entry (e.g. resumeCircuitBreak)
    // comes through this path rather than start_workflow, so hydrate before dedup /
    // append — otherwise the next LLM turn would see only the injected tool call.
    crate::agent::lifecycle::ensure_cache_initialized(active_sessions, &session_id).await?;

    // Early return if this assistant message is a duplicate of the last message in the session cache
    let is_duplicate = {
        let sessions = active_sessions.read().await;
        if let Some(session) = sessions.get(&session_id) {
            let session_messages = session.messages.read().await;
            if let Some(last_msg) = session_messages.last() {
                let last_sig = crate::services::message_service::message_signature(last_msg);
                let current_sig =
                    crate::services::message_service::message_signature(&assistant_message);
                last_sig.is_some() && last_sig == current_sig
            } else {
                false
            }
        } else {
            false
        }
    };

    // #2967: a duplicate is only safe to drop when something else will settle
    // the turn (the previous turn already finished, or a tool execution is
    // pending). A matching reply on a Busy session with nothing pending is the
    // resample case and must be processed; the expected-response-id guard
    // still rejects a genuine double delivery of an already-consumed reply.
    // Note the changed outcome for that genuine double delivery on a Busy
    // session: it no longer returns Ok(()) silently here — it falls through
    // to the expected-response-id guard, which returns an error the executor
    // logs at error level. No state is damaged by the rejection.
    let is_duplicate =
        is_duplicate && !busy_session_awaits_reply(active_sessions, &session_id).await;

    if is_duplicate {
        log::info!(
            "Skipping duplicate LLM response message in session {}: msg_id={}",
            session_id,
            assistant_message.id
        );
        return Ok(());
    }

    // Check cancellation and determine whether Idle tool-call entry is allowed
    let allow_idle_tool_entry = assistant_message
        .tool_calls
        .as_ref()
        .map(|calls| !calls.is_empty())
        .unwrap_or(false);
    let is_ui_tool = assistant_message_has_only_ui_tool_calls(&assistant_message);

    let admission = response_admission::inspect_response_admission(
        active_sessions,
        &session_id,
        allow_idle_tool_entry,
        is_ui_tool,
    )
    .await?;

    if admission.should_mark_busy {
        let dispatcher = TauriEventDispatcher::from_handle(app_handle);
        enter_idle_tool_execution_with_dispatcher(
            session_repo,
            active_sessions,
            proxy_manager,
            &dispatcher,
            &session_id,
        )
        .await?;
    }

    // [Message ID Matching] Use pre-generated ID if available
    if !admission.skip_expected_response_id_check {
        response_admission::consume_expected_response_id(
            active_sessions,
            &session_id,
            &assistant_message.id,
            is_ui_tool,
        )
        .await?;
    }

    // [Truncated/Malformed tool-args] A reply whose tool-call arguments are not a
    // JSON object (usually cut off at the output-token limit by degenerate
    // generation) never goes into history. Resample it a bounded number of times;
    // after that the policy replaces the calls with a circuit break.
    if let response_circuit_breaker::InvalidToolArgsOutcome::Resample {
        tool_name,
        attempt,
        max_resamples,
    } = response_circuit_breaker::apply_invalid_tool_args_policy(
        active_sessions,
        &session_id,
        &mut assistant_message,
    )
    .await
    {
        let wry_handle =
            crate::agent::tauri_events::downcast_wry_handle(app_handle).ok_or_else(|| {
                "resample_after_invalid_tool_args requires the Wry runtime".to_string()
            })?;
        return resample_after_invalid_tool_args(
            session_repo,
            active_sessions,
            proxy_manager,
            wry_handle,
            &session_id,
            &tool_name,
            attempt,
            max_resamples,
        )
        .await;
    }

    // [Circuit Breaker] Pre-process: Check for loops and inject circuit breaker if needed
    let circuit_breaker_preprocess = response_circuit_breaker::preprocess_assistant_tool_calls(
        active_sessions,
        &session_id,
        &mut assistant_message,
    )
    .await;
    let loop_prevention_short_circuits = circuit_breaker_preprocess.loop_prevention_short_circuits;
    let tool_loop_resample = circuit_breaker_preprocess.tool_loop_resample;

    // Check if content is also empty (abnormal empty response).
    // Note: A message with tool calls but no content is VALID and normal.
    // We check that at least one content item has meaningful text (matching
    // the frontend's hasContent logic), so that Gemini-style empty-text
    // responses like [{type:"text", text:""}] are not treated as valid content.
    let assistant_shape = inspect_assistant_message_shape(&assistant_message);

    if !assistant_shape.has_tool_calls {
        if !assistant_shape.has_renderable_content && !assistant_shape.has_thinking {
            // content, tool_calls, AND thinking are all empty - this is an error
            log::warn!(
                "⚠️  Empty LLM response detected for session {}: no content, tool calls, or thinking. This may indicate a model inference issue.",
                session_id
            );
            let runtime_error = AgentRuntimeError::new(
                AgentRuntimeErrorType::AiServiceError,
                "The AI model returned an empty response with no content, tool calls, or thinking. This may indicate a model inference issue, context overflow, or generation failure. Please try again.",
            )
            .with_code("EMPTY_LLM_RESPONSE");
            let wry_handle = crate::agent::tauri_events::downcast_wry_handle(app_handle)
                .ok_or_else(|| {
                    "settle_session_and_finalize_error requires the Wry runtime".to_string()
                })?;
            crate::agent::workflow::settle_session_and_finalize_error(
                session_repo,
                active_sessions,
                wry_handle,
                &session_id,
                None,
                runtime_error,
            )
            .await?;
            return Ok(());
        }

        if assistant_shape.is_thinking_only_completion() {
            let wry_handle = crate::agent::tauri_events::downcast_wry_handle(app_handle)
                .ok_or_else(|| {
                    "handle_thinking_only_completion requires the Wry runtime".to_string()
                })?;
            return crate::agent::llm::stream_recovery::handle_thinking_only_completion(
                session_repo,
                active_sessions,
                proxy_manager,
                wry_handle,
                session_id.clone(),
                assistant_message.id.clone(),
            )
            .await
            .map(|_| ());
        }

        if recover_malformed_tool_markup(
            session_repo,
            active_sessions,
            proxy_manager,
            app_handle,
            &session_id,
            &assistant_message,
        )
        .await?
        {
            return Ok(());
        }
    }

    // The `MessageDisplay` hook can take up to its handler timeout, so the turn
    // is captured before it runs: a terminate, or a Stop followed by a new
    // message, cancels *and replaces* the session's token while the hook runs,
    // and only this snapshot can prove the admitted turn was dropped.
    let Some(admitted_cancellation) =
        response_display::admitted_turn_token(active_sessions, &session_id).await
    else {
        return Err(format!("Session not found: {}", session_id));
    };

    let display_text = match tool_loop_resample {
        Some(_) => None,
        None => {
            response_display::display_override(active_sessions, &session_id, &assistant_message)
                .await
        }
    };

    // [Race Mitigation] The admitted turn must still be the live one after the
    // display hook: a response whose turn was terminated, or stopped and
    // restarted, while the hook ran is discarded even though the session now
    // holds a fresh, uncancelled token.
    match response_display::check_admitted_turn(
        active_sessions,
        &session_id,
        &admitted_cancellation,
    )
    .await
    {
        response_display::TurnGate::Continue => {}
        response_display::TurnGate::Discard => {
            log::info!(
                "Workflow was cancelled or reset for session {} after admission. Discarding LLM response.",
                session_id
            );
            return Ok(());
        }
        response_display::TurnGate::SessionGone => {
            return Err(format!("Session not found: {}", session_id));
        }
    }

    // Experimental resample: discard the looped assistant payload and request a
    // fresh completion without caching, emitting, or persisting a phantom tool call.
    if let Some(resample_decision) = tool_loop_resample {
        if let Some(prompt_tokens) = extract_prompt_tokens(&assistant_message) {
            persist_prompt_token_checkpoint(active_sessions, &session_id, prompt_tokens).await;
        }

        reset_streaming_recovery_retry_counts(active_sessions, &session_id).await;

        log::warn!(
            "Tool-loop resample triggered for session {} tool {} (count={}, kind={:?}, attempt_index={}, max_retries={})",
            session_id,
            resample_decision.tool_name,
            resample_decision.count,
            resample_decision.kind,
            resample_decision.attempt_index,
            resample_decision.max_retries
        );

        // Queued user messages are promoted inside request_llm_completion
        // (process_pending_messages → claim_all_pending_messages).
        let wry_handle =
            crate::agent::tauri_events::downcast_wry_handle(app_handle).ok_or_else(|| {
                "request_llm_completion_with_recovery requires the Wry runtime".to_string()
            })?;
        if let Err(e) = crate::agent::llm::request_llm_completion_with_recovery(
            session_repo,
            active_sessions,
            proxy_manager,
            wry_handle,
            session_id.clone(),
        )
        .await
        {
            log::error!(
                "Failed to request LLM completion after tool-loop resample: {}",
                e
            );
            return Err(format!(
                "Failed to request LLM completion after tool-loop resample: {}",
                e
            ));
        }

        // Count the resample only after a replacement completion was successfully
        // scheduled — failed retries must not consume the session budget.
        response_circuit_breaker::increment_tool_loop_resample_attempt(
            active_sessions,
            &session_id,
            &resample_decision.budget_key,
        )
        .await;

        return Ok(());
    }

    if let Some(prompt_tokens) = extract_prompt_tokens(&assistant_message) {
        persist_prompt_token_checkpoint(active_sessions, &session_id, prompt_tokens).await;
    }

    // 1. Add assistant message to cache
    cache_assistant_message(active_sessions, &session_id, &assistant_message).await;

    // 2. Emit MessageAdded event
    let message_added_event = crate::agent::events::AgentEvent::MessageAdded {
        session_id: session_id.clone(),
        message: Box::new(match display_text {
            Some(text) => response_display::with_display_text(&assistant_message, text),
            None => assistant_message.clone(),
        }),
    };
    TauriEventDispatcher::from_handle(app_handle)
        .emit_agent_event(message_added_event)
        .map_err(|e| format!("Failed to emit MessageAdded event: {}", e))?;

    let msg_for_db = assistant_message.clone();

    // Parse tool calls
    // ⚡ Bolt: Use take() to move the vector out of the struct instead of cloning it, saving a deep copy.
    let tool_calls: Vec<ToolCall> = assistant_message.tool_calls.take().unwrap_or_default();

    if tool_calls.is_empty() {
        reset_streaming_recovery_retry_counts(active_sessions, &session_id).await;

        if crate::agent::workflow::session_has_pending_events(active_sessions, &session_id).await {
            persist_assistant_message_to_db(&msg_for_db).await?;
            crate::agent::workflow::continue_workflow_if_pending_events(
                session_repo,
                active_sessions,
                proxy_manager,
                app_handle,
                &crate::agent::workflow::LlmCompletionRestart,
                &session_id,
            )
            .await?;
            return Ok(());
        }

        let restarted = crate::agent::workflow::settle_session_and_go_idle(
            session_repo,
            active_sessions,
            proxy_manager,
            app_handle,
            &crate::agent::workflow::LlmCompletionRestart,
            &session_id,
            Some(&msg_for_db),
            crate::agent::events::WorkflowCompletionReason::Natural,
        )
        .await?;

        if !restarted {
            log::info!("Completed workflow for session: {}", session_id);
        }
    } else {
        persist_assistant_message_to_db(&msg_for_db).await?;

        // Tools found! Initiate execution
        log::info!(
            "Processing {} tool calls for session: {}",
            tool_calls.len(),
            session_id
        );

        reset_streaming_recovery_retry_counts(active_sessions, &session_id).await;

        // Update status to Busy
        crate::agent::lifecycle::update_session_status(
            session_repo,
            active_sessions,
            app_handle,
            &session_id,
            SessionStatus::Busy,
        )
        .await?;

        // Initialize pending execution state
        initialize_pending_execution(
            active_sessions,
            &session_id,
            &assistant_message.id,
            &tool_calls,
        )
        .await;

        // Execute tool calls
        // 🔥 CRITICAL CHANGE: Execute tools SEQUENTIALLY to prevent race conditions
        // (e.g., writeFile followed by editFile on the same file)
        let session_repo_clone = session_repo.clone();
        let active_sessions_clone = active_sessions.clone();
        let app_handle_clone = crate::agent::tauri_events::downcast_wry_handle(app_handle)
            .ok_or_else(|| {
                "handle_llm_response tool execution requires the Wry runtime".to_string()
            })?
            .clone();
        let proxy_manager_clone = proxy_manager.clone();
        let session_id_clone = session_id.clone();

        // ⚡ Bolt: Move tool_calls into the async block instead of cloning it.
        tokio::spawn(async move {
            tool_execution::execute_tool_calls(
                session_repo_clone,
                active_sessions_clone,
                proxy_manager_clone,
                app_handle_clone,
                session_id_clone,
                tool_calls,
                loop_prevention_short_circuits,
            )
            .await;
        });
    }

    Ok(())
}

/// Handle LLM error from frontend
pub async fn handle_llm_error_with_outcome(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    app_handle: &AppHandle,
    session_id: String,
    error: AgentRuntimeError,
) -> Result<LlmErrorHandlingOutcome, String> {
    log::error!(
        "LLM error for session {}: {}",
        session_id,
        error.display_message
    );

    let context_settings =
        crate::agent::llm::completion::load_context_management_settings_for_session(
            active_sessions,
            &session_id,
        )
        .await;
    let context_strategy = context_settings.context_strategy().to_string();

    if matches!(
        error.error_type,
        crate::agent::llm::types::AgentRuntimeErrorType::ContextLimitError
    ) && crate::agent::llm::completion::uses_compaction_strategy(&context_strategy)
    {
        match crate::agent::llm::trigger_preflight_compaction_for_session(
            active_sessions,
            app_handle,
            &session_id,
        )
        .await
        {
            Ok(true) => {
                log::info!(
                    "Recovered context-limit error by arming compaction recovery for session {}",
                    session_id
                );
                return Ok(LlmErrorHandlingOutcome::RecoveredByCompaction);
            }
            Ok(false) => {
                log::warn!(
                    "Context-limit error could not trigger compaction recovery for session {}",
                    session_id
                );
            }
            Err(compaction_error) => {
                log::error!(
                    "Failed to trigger compaction recovery after context-limit error for session {}: {}",
                    session_id,
                    compaction_error
                );
            }
        }
    } else if matches!(
        error.error_type,
        crate::agent::llm::types::AgentRuntimeErrorType::ContextLimitError
    ) {
        log::warn!(
            "Context-limit error will not trigger compaction recovery because strategy={} for session {}",
            context_strategy,
            session_id
        );
    }

    crate::agent::workflow::settle_session_and_finalize_error(
        session_repo,
        active_sessions,
        app_handle,
        &session_id,
        None,
        error,
    )
    .await?;

    Ok(LlmErrorHandlingOutcome::FinalizedWorkflowError)
}

pub async fn handle_llm_error(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    app_handle: &AppHandle,
    session_id: String,
    error: AgentRuntimeError,
) -> Result<(), String> {
    handle_llm_error_with_outcome(session_repo, active_sessions, app_handle, session_id, error)
        .await
        .map(|_| ())
}

pub async fn finalize_workflow_error_with_dispatcher(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    app_handle: &AppHandle,
    session_id: String,
    error: AgentRuntimeError,
) -> Result<(), String> {
    crate::agent::workflow::settle_session_and_finalize_error(
        session_repo,
        active_sessions,
        app_handle,
        &session_id,
        None,
        error,
    )
    .await
}
