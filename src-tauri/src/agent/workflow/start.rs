use crate::agent::concurrency::{acquire_queued_permit, QueuedPermitError};
use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::AgentSession;
use crate::agent::tauri_events::{shared_event_dispatcher, TauriEventDispatcher};
use crate::mcp::MCPServiceProxyManager;
use crate::models::chat::Message;
use crate::repositories::session_repository::SessionRepository;
use crate::repositories::SessionStatus;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::AppHandle;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

pub async fn reset_session_execution_state(session: &mut AgentSession) {
    session.cancel_pending.store(false, Ordering::SeqCst);
    session.cancellation_token = CancellationToken::new();
    *session.repeated_thinking_retry_count.write().await = 0;
    *session.repeated_text_loop_retry_count.write().await = 0;
    *session.reasoning_budget_retry_count.write().await = 0;
    *session.malformed_tool_markup_retry_count.write().await = 0;
    *session.invalid_tool_args_retry_count.write().await = 0;
    // Drop any in-flight tool batch marker so a restarted turn cannot treat a
    // prior PendingToolExecution (and its deferred history) as still open.
    if let Some(pending) = session.pending_execution.take() {
        if !pending.deferred_history_append.is_empty() {
            log::warn!(
                "Discarding {} deferred history message(s) while resetting execution state for session {}",
                pending.deferred_history_append.len(),
                session.metadata.id
            );
        }
    }
    // Safety valve: clear any stale in-flight compaction state before
    // explicitly starting or restarting a workflow from the current stack.
    session.compaction.clear_runtime_state(false).await;
    session.tool_loop_resample_attempts.write().await.clear();
    session.tool_poll_trackers.write().await.clear();
}

/// Begin a new workflow execution for `session_id`: bump the proxy manager's
/// per-session execution counter and record the returned id on the in-memory
/// session so tool batches carry it to `call_tool_with_execution` (#3131).
pub async fn begin_workflow_execution(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    session_id: &str,
) -> u64 {
    let execution = proxy_manager.begin_session_execution(session_id).await;
    if let Some(session) = active_sessions.read().await.get(session_id) {
        session
            .workflow_execution
            .store(execution, std::sync::atomic::Ordering::SeqCst);
    }
    execution
}

pub async fn start_workflow<R: tauri::Runtime>(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    app_handle: &AppHandle<R>,
    session_id: String,
    user_message: Message,
) -> Result<(), String> {
    // Ensure the message cache is populated from DB before the dedup check.
    // Without this, an uninitialized (empty) cache would silently pass the duplicate
    // check, and the session would get stuck in Busy state when the second dedup
    // in append_user_message_to_session correctly rejects the duplicate after init.
    crate::agent::lifecycle::ensure_cache_initialized(active_sessions, &session_id).await?;

    // Note: we intentionally do NOT check is_cancelled() here.
    // cancel_workflow (soft cancel) leaves the token in a cancelled state to block
    // stale LLM responses, but start_workflow resets it unconditionally below.
    // Failing here would prevent users from sending new messages after a cancel.

    // Check status, deduplicate, and queue if busy (Atomic Check-and-Act)
    let should_queue = {
        let active = active_sessions.read().await;
        if let Some(session) = active.get(&session_id) {
            // Deduplicate: Check if message ID already exists
            {
                let messages = session.messages.read().await;
                if messages.iter().any(|m| m.id == user_message.id) {
                    log::warn!(
                        "Ignoring duplicate message start_workflow: {}",
                        user_message.id
                    );
                    return Ok(());
                }
            }

            // Check Status
            let is_transitioning_to_busy = {
                let trans = session.status_transition.read().await;
                matches!(
                    trans.as_ref(),
                    Some(crate::agent::state::SessionStatusTransition::ToStatus(
                        SessionStatus::Busy | SessionStatus::Queued
                    ))
                )
            };

            // Queue while compaction is in flight (Manual or Preflight). Starting a
            // new workflow here would call reset_session_execution_state and clear
            // the in-flight compact, racing the compact LLM call.
            let compaction_in_flight = session.compaction.snapshot().await.is_in_flight();

            if session.metadata.status == SessionStatus::Busy
                || session.metadata.status == SessionStatus::Queued
                || session.metadata.status == SessionStatus::Provisioning
                || is_transitioning_to_busy
                || compaction_in_flight
            {
                log::info!(
                    "Session {} is busy, queued, or compacting. Queueing message: {} in pending_events only.",
                    session_id,
                    user_message.id
                );
                true // Signal that we queued it
            } else {
                false // Not busy/queued, proceed to start workflow
            }
        } else {
            false // Session not found, will be handled by standard flow (or fail there)
        }
    }; // Lock released here

    if should_queue {
        // Add to Pending Events and Persist to DB without touching session.messages
        // This prevents polluting the active context window mid-tool-execution
        crate::services::MessageService::queue_user_message(
            active_sessions,
            &TauriEventDispatcher::from_handle(app_handle),
            &session_id,
            &user_message,
        )
        .await?;

        // Do NOT call request_llm_completion. The existing busy workflow will pick it up.
        // Do NOT emit MessageAdded (it will be emitted when drained).
        return Ok(());
    }

    let app_handle = crate::agent::tauri_events::downcast_wry_handle(app_handle)
        .ok_or_else(|| "start_workflow requires the Wry runtime".to_string())?;

    // Explicit new workflow start: reset all cancellation state.
    // Uses a write lock to also reset the cancellation_token, which cancel_workflow
    // may have left in a cancelled state to block stale LLM responses.
    {
        let mut active = active_sessions.write().await;
        if let Some(session) = active.get_mut(&session_id) {
            reset_session_execution_state(session).await;
        }
    }
    // A new workflow execution begins here (#3131): bump the session's execution
    // id so dispatch carried from the previous execution is rejected, and record
    // the id on the session so this execution's tool batches carry it to
    // `call_tool_with_execution`.
    begin_workflow_execution(active_sessions, proxy_manager, &session_id).await;
    proxy_manager
        .clear_process_cancel_pending(&session_id)
        .await;

    // --- STANDARD START WORKFLOW (Idle/Paused) ---

    // UserPromptSubmit hook (#2925): runs before queueing/sending the prompt.
    // The dispatch itself is shared with the message-injection path (#3268),
    // so follow-up prompts see the same hook behavior as this first prompt.
    let prompt_text = user_message
        .content
        .iter()
        .find_map(|c| match c {
            crate::mcp::types::MCPContent::Text { text } => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    dispatch_user_prompt_submit_hook(&session_id, &prompt_text).await?;

    // Update status to Queued immediately
    crate::agent::lifecycle::update_session_status(
        session_repo,
        active_sessions,
        app_handle,
        &session_id,
        SessionStatus::Queued,
    )
    .await?;

    // Emit workflow started event
    let event = crate::agent::events::AgentEvent::WorkflowStarted {
        session_id: session_id.clone(),
    };
    log::info!("Emitting WorkflowStarted event for session: {}", session_id);
    if let Err(e) = TauriEventDispatcher::from_handle(app_handle).emit_agent_event(event) {
        log::error!("Failed to emit WorkflowStarted event: {}", e);
        return Err(format!("Failed to emit event: {}", e));
    }

    // Delegate message deduplication, cache update, DB insertion, and UI event emission
    // to the MessageService to maintain clean architectural boundaries.
    crate::services::MessageService::append_user_message_to_session(
        active_sessions,
        &TauriEventDispatcher::from_handle(app_handle),
        &session_id,
        &user_message,
    )
    .await?;

    log::info!(
        "Queued workflow for session: {} with message: {}",
        session_id,
        user_message.id
    );

    let session_repo = Arc::clone(session_repo);
    let active_sessions = Arc::clone(active_sessions);
    let proxy_manager = Arc::clone(proxy_manager);
    let app_handle = app_handle.clone();
    let session_id_clone = session_id.clone();

    tokio::spawn(async move {
        // 1. Acquire active agent permit first (blocks safely outside transition
        //    lock). One shared queued-acquire helper (#3086 G1.4): aborts when
        //    the session is cancelled while queued, and treats a vanished
        //    session explicitly instead of waiting on a token that cannot fire.
        let permit = match acquire_queued_permit(
            crate::state::get_concurrency_gate(),
            &active_sessions,
            &session_id_clone,
        )
        .await
        {
            Ok(p) => p,
            Err(QueuedPermitError::Cancelled) => {
                log::info!(
                    "Session {} cancelled while waiting in concurrency queue. Aborting background start.",
                    session_id_clone
                );
                return;
            }
            Err(QueuedPermitError::MissingSession) => {
                log::warn!(
                    "Session {} disappeared while waiting in concurrency queue. Aborting background start.",
                    session_id_clone
                );
                return;
            }
            Err(QueuedPermitError::Gate(e)) => {
                log::error!(
                    "Failed to acquire active agent permit for session {}: {}",
                    session_id_clone,
                    e
                );
                let error_event = crate::agent::events::AgentEvent::WorkflowError {
                    session_id: session_id_clone.clone(),
                    error: crate::agent::llm::types::AgentRuntimeError::new(
                        crate::agent::llm::types::AgentRuntimeErrorType::AiServiceError,
                        e.to_string(),
                    )
                    .with_code("BACKGROUND_WORKFLOW_FAILED"),
                };
                let _ =
                    TauriEventDispatcher::from_handle(&app_handle).emit_agent_event(error_event);
                return;
            }
        };

        // 2. Put permit into memory and verify not cancelled/changed
        {
            let mut active = active_sessions.write().await;
            if let Some(session) = active.get_mut(&session_id_clone) {
                if session.cancellation_token.is_cancelled()
                    || session.metadata.status != SessionStatus::Queued
                {
                    log::info!(
                        "Session {} cancelled or status changed while queued. Aborting background start.",
                        session_id_clone
                    );
                    drop(permit);
                    return;
                }
                session.active_permit = Some(permit);
            } else {
                log::warn!(
                    "Session {} not found in active sessions during background start. Aborting.",
                    session_id_clone
                );
                drop(permit);
                return;
            }
        }

        // Transition status to Busy (bypasses concurrency gate block since permit is held)
        let promoted = crate::agent::lifecycle::promote_queued_session_to_busy(
            &session_repo,
            &active_sessions,
            &app_handle,
            &session_id_clone,
        )
        .await;
        if let Ok(false) = promoted {
            log::info!(
                "Session {} left Queued before its workflow started. Not starting it.",
                session_id_clone
            );
            return;
        }
        if let Err(e) = promoted {
            log::error!(
                "Failed to transition session {} to Busy: {}",
                session_id_clone,
                e
            );
            {
                let mut active = active_sessions.write().await;
                if let Some(session) = active.get_mut(&session_id_clone) {
                    session.active_permit.take();
                }
            }
            let error_event = crate::agent::events::AgentEvent::WorkflowError {
                session_id: session_id_clone.clone(),
                error: crate::agent::llm::types::AgentRuntimeError::new(
                    crate::agent::llm::types::AgentRuntimeErrorType::AiServiceError,
                    e.to_string(),
                )
                .with_code("BACKGROUND_WORKFLOW_FAILED"),
            };
            let _ = TauriEventDispatcher::from_handle(&app_handle).emit_agent_event(error_event);
            return;
        }

        let proxy_ready_timeout = proxy_manager.startup_timeout_secs().await;
        if let Err(e) = ensure_proxy_ready(
            &proxy_manager,
            &app_handle,
            &session_id_clone,
            proxy_ready_timeout,
        )
        .await
        {
            log::error!(
                "Proxy check failed during background start for session {}: {}",
                session_id_clone,
                e
            );
            let error = crate::agent::llm::types::AgentRuntimeError::new(
                crate::agent::llm::types::AgentRuntimeErrorType::AiServiceError,
                e.to_string(),
            )
            .with_code("BACKGROUND_WORKFLOW_FAILED");
            let _ = crate::agent::workflow::finish::finalize_session_error(
                &session_repo,
                &active_sessions,
                &app_handle,
                &session_id_clone,
                error,
            )
            .await;
            return;
        }

        // Request LLM completion with cached messages
        if let Err(e) = crate::agent::llm::request_llm_completion_with_recovery(
            &session_repo,
            &active_sessions,
            &proxy_manager,
            &app_handle,
            session_id_clone.clone(),
        )
        .await
        {
            log::error!(
                "LLM completion failed in background start for session {}: {:?}",
                session_id_clone,
                e
            );
            let error = crate::agent::llm::types::AgentRuntimeError::new(
                crate::agent::llm::types::AgentRuntimeErrorType::AiServiceError,
                e.to_string(),
            )
            .with_code("BACKGROUND_WORKFLOW_FAILED");
            let _ = crate::agent::workflow::finish::finalize_session_error(
                &session_repo,
                &active_sessions,
                &app_handle,
                &session_id_clone,
                error,
            )
            .await;
        }
    });

    Ok(())
}

/// Helper to ensure a proxy exists for the session before invoking LLM
///
/// `app_handle` is optional so product-code tests can drive this exact entry
/// without a Tauri app; production callers always pass their handle.
pub(crate) async fn ensure_proxy_exists(
    proxy_manager: &Arc<MCPServiceProxyManager>,
    app_handle: Option<&AppHandle>,
    session_id: &str,
) -> Result<(), String> {
    // This function is shared by every workflow entry, including automatic
    // wakes (MCP channel notification, scheduled job, compaction continuation,
    // background resume). Stale dispatches from a terminated execution are
    // rejected by the per-session execution id (#3131), not by a fence.

    if proxy_manager.get_proxy(session_id).await.is_some() {
        return Ok(());
    }

    log::warn!(
        "MCP proxy missing for session {} during workflow start. Recreating...",
        session_id
    );

    match proxy_manager
        .ensure_configured_proxy(session_id, app_handle.map(shared_event_dispatcher))
        .await
    {
        Ok(_) => {
            log::info!(
                "Successfully ensured configured MCP proxy for session: {}",
                session_id
            );
        }
        Err(error)
            if error == format!("Session not found: {}", session_id)
                || error == "Session has no config" =>
        {
            log::error!(
                "Cannot recreate proxy during workflow start for session {}: {}",
                session_id,
                error
            );
        }
        Err(error) => return Err(error),
    }

    Ok(())
}

/// Ensure workflow execution never mistakes "missing proxy" for "ready proxy".
pub(crate) async fn ensure_proxy_ready(
    proxy_manager: &Arc<MCPServiceProxyManager>,
    app_handle: &AppHandle,
    session_id: &str,
    timeout_secs: u64,
) -> Result<(), String> {
    ensure_proxy_exists(proxy_manager, Some(app_handle), session_id).await?;
    proxy_manager
        .wait_until_proxy_ready(session_id, timeout_secs)
        .await
}

/// Dispatch the `UserPromptSubmit` hook for a prompt that starts a workflow
/// and apply its outcome (#2925, #3268). One shared function for both entry
/// paths — `start_workflow` here and the message-injection path
/// (`session_manager::message_injection`) — so follow-up prompts from the
/// chat input, the Session API `POST /messages`, and `agent__messageToSession`
/// see the same block and `additionalContext` behavior as the first prompt.
pub(crate) async fn dispatch_user_prompt_submit_hook(
    session_id: &str,
    prompt_text: &str,
) -> Result<(), String> {
    // A `block` decision stops the prompt and returns the reason;
    // `additionalContext` is queued into per-turn volatile hook context for
    // this turn's LLM request.
    crate::services::hooks::reset_stop_hook_continuations(session_id);
    let mut params = crate::services::hooks::HookEnvelopeParams::new(
        session_id,
        std::path::PathBuf::from("."),
        crate::services::hooks::HookEvent::UserPromptSubmit,
    );
    params.prompt = Some(prompt_text.to_string());
    let outcome = crate::services::hooks::dispatch_hook_event(
        crate::services::hooks::HookEvent::UserPromptSubmit,
        "",
        &params,
        session_id,
    )
    .await;
    evaluate_user_prompt_hook_outcome(session_id, outcome)
}

/// Apply `UserPromptSubmit` hook outcome before queueing the prompt (#2925 G1.2).
pub(crate) fn evaluate_user_prompt_hook_outcome(
    session_id: &str,
    outcome: crate::services::hooks::HookDispatchResult,
) -> Result<(), String> {
    // `continue: false` (#3004): the prompt is not queued and the user sees the
    // hook's `stopReason`. It is checked first because stopping outranks blocking.
    if outcome.stops_processing {
        return Err(outcome.stop_message("Prompt stopped by UserPromptSubmit hook."));
    }
    if outcome.decision == Some(crate::services::hooks::HookDecision::Block) {
        let reason = outcome
            .reason
            .filter(|r| !r.trim().is_empty())
            .unwrap_or_else(|| "Prompt blocked by UserPromptSubmit hook.".to_string());
        return Err(reason);
    }
    if let Some(ctx) = outcome.joined_additional_context() {
        crate::services::hooks::push_turn_hook_context(session_id, &ctx);
    }
    Ok(())
}

#[cfg(test)]
mod user_prompt_hook_tests {
    use super::evaluate_user_prompt_hook_outcome;
    use crate::services::hooks::{
        clear_hook_context, take_turn_hook_context, HookDecision, HookDispatchResult,
    };

    #[test]
    fn block_returns_reason_without_queueing_turn_context() {
        let sid = "start-hook-block-test";
        clear_hook_context(sid);
        let outcome = HookDispatchResult {
            additional_context: vec!["should not be queued".to_string()],
            decision: Some(HookDecision::Block),
            reason: Some("prompt rejected by policy".to_string()),
            updated_input: None,
            stop_reason: None,
            stops_processing: false,
            display_content: None,
        };
        let err = evaluate_user_prompt_hook_outcome(sid, outcome).unwrap_err();
        assert_eq!(err, "prompt rejected by policy");
        assert!(take_turn_hook_context(sid).is_none());
    }

    #[test]
    fn stop_hook_returns_stop_reason_and_skips_the_turn() {
        let sid = "start-hook-stop-test";
        clear_hook_context(sid);
        let outcome = HookDispatchResult {
            additional_context: vec!["must not be queued".to_string()],
            decision: None,
            reason: None,
            updated_input: None,
            stop_reason: Some("budget exhausted".to_string()),
            stops_processing: true,
            display_content: None,
        };
        let err = evaluate_user_prompt_hook_outcome(sid, outcome).unwrap_err();
        assert_eq!(err, "budget exhausted");
        assert!(take_turn_hook_context(sid).is_none());
    }

    #[test]
    fn stop_without_stop_reason_uses_the_fallback_text() {
        let sid = "start-hook-stop-fallback-test";
        clear_hook_context(sid);
        let outcome = HookDispatchResult {
            additional_context: vec![],
            decision: None,
            reason: None,
            updated_input: None,
            stop_reason: None,
            stops_processing: true,
            display_content: None,
        };
        let err = evaluate_user_prompt_hook_outcome(sid, outcome).unwrap_err();
        assert_eq!(err, "Prompt stopped by UserPromptSubmit hook.");
    }

    #[test]
    fn non_blocking_outcome_queues_turn_context() {
        let sid = "start-hook-ctx-test";
        clear_hook_context(sid);
        let outcome = HookDispatchResult {
            additional_context: vec!["inject for this turn".to_string()],
            decision: None,
            reason: None,
            updated_input: None,
            stop_reason: None,
            stops_processing: false,
            display_content: None,
        };
        evaluate_user_prompt_hook_outcome(sid, outcome).unwrap();
        assert_eq!(
            take_turn_hook_context(sid).as_deref(),
            Some("inject for this turn")
        );
        clear_hook_context(sid);
    }
}
