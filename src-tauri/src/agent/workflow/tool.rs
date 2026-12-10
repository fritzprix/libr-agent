use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::AgentSession;
use crate::agent::tauri_events::TauriEventDispatcher;
use crate::agent::workflow::cancel::{
    should_consume_cancel_at_message_boundary, should_discard_workflow_before_continuation,
};
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::session_repository::{SessionAttentionReason, SessionRepository};
use crate::repositories::SessionStatus;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::AppHandle;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

/// Helper to handle tool result and trigger next steps if valid
pub async fn continue_workflow_after_tool<R: tauri::Runtime>(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    app_handle: &AppHandle<R>,
    session_id: String,
    tool_call_id: String,
    result: crate::commands::agent_commands::ToolExecutionResult,
) -> Result<(), String> {
    use crate::mcp::types::MCPContent;

    match crate::agent::tools::handle_tool_result(
        active_sessions,
        app_handle,
        session_id.clone(),
        tool_call_id,
        result,
    )
    .await
    {
        Ok(Some((completed_message, all_completed, deferred_history))) => {
            let completed_messages = crate::agent::tools::spill_oversized_tool_result_messages(
                &session_id,
                vec![completed_message],
            )
            .await
            .map_err(|e| {
                log::error!(
                    "Failed to externalize oversized tool result messages for session {}: {}",
                    session_id,
                    e
                );
                e
            })?;

            // Ingest the completed tool message immediately!
            crate::services::MessageService::inject_messages_to_session(
                active_sessions,
                &TauriEventDispatcher::from_handle(app_handle),
                &session_id,
                completed_messages,
                true,
            )
            .await
            .map_err(|e| {
                log::error!(
                    "Failed to inject tool result messages into session cache: {}",
                    e
                );
                e
            })?;

            // Flush UI/history rows that waited so they never interleave inside
            // an open assistant→tool chain.
            if !deferred_history.is_empty() {
                crate::services::MessageService::inject_messages_to_session(
                    active_sessions,
                    &TauriEventDispatcher::from_handle(app_handle),
                    &session_id,
                    deferred_history,
                    true,
                )
                .await
                .map_err(|e| {
                    log::error!(
                        "Failed to flush deferred history append for session {}: {}",
                        session_id,
                        e
                    );
                    e
                })?;
            }

            if !all_completed {
                // If not all tools are completed, we are still waiting for other tools to execute.
                return Ok(());
            }

            log::info!(
                "All tool results received for session {}. Proceeding.",
                session_id
            );

            // Message-boundary cancel handling:
            // Cancel during a tool batch keeps cancel_pending=true and cancels the
            // token immediately; remaining tools get cancel tombstones in
            // execute_tool_calls. Once the batch is complete, consume the flag here
            // and pause so we do not start another LLM turn.
            let (token_cancelled, should_stop_after_message) = {
                let sessions = active_sessions.read().await;
                sessions
                    .get(&session_id)
                    .map(|session| {
                        (
                            session.cancellation_token.is_cancelled(),
                            session.cancel_pending.load(Ordering::SeqCst),
                        )
                    })
                    .unwrap_or((false, false))
            };

            if should_consume_cancel_at_message_boundary(should_stop_after_message) {
                log::info!(
                    "Consumed pending cancel at message boundary for session {}",
                    session_id
                );

                {
                    let mut sessions = active_sessions.write().await;
                    if let Some(session) = sessions.get_mut(&session_id) {
                        session.cancel_pending.store(false, Ordering::SeqCst);
                        session.cancellation_token = CancellationToken::new();
                    }
                }

                // Soft cancel preserves the durable waiting prompt queue.

                let _ = crate::agent::lifecycle::update_session_status(
                    session_repo,
                    active_sessions,
                    app_handle,
                    &session_id,
                    SessionStatus::Paused,
                )
                .await;

                let event = crate::agent::events::AgentEvent::WorkflowCompleted {
                    session_id: session_id.clone(),
                    reason: crate::agent::events::WorkflowCompletionReason::Cancelled,
                    stop_reason: None,
                };
                let _ = TauriEventDispatcher::from_handle(app_handle).emit_agent_event(event);
                return Ok(());
            }

            // A cancelled token without a pending boundary cancel indicates that
            // this result belongs to an older workflow generation (for example,
            // after a reset). Do not let that stale result restart the workflow.
            if should_discard_workflow_before_continuation(
                token_cancelled,
                should_stop_after_message,
            ) {
                log::info!(
                    "Workflow was cancelled or reset for session {} before continuation. Discarding stale result.",
                    session_id
                );
                return Ok(());
            }

            // Check for UI interaction (stop condition)
            let has_ui_interaction = {
                let sessions = active_sessions.read().await;
                if let Some(session) = sessions.get(&session_id) {
                    let msgs = session.messages.read().await;
                    let mut has_resource = false;
                    for msg in msgs.iter().rev() {
                        if msg.role == "assistant" {
                            break;
                        }
                        if msg.role == "tool"
                            && msg
                                .content
                                .iter()
                                .any(|c| matches!(c, MCPContent::Resource { .. }))
                        {
                            has_resource = true;
                            break;
                        }
                    }
                    has_resource
                } else {
                    false
                }
            };

            if has_ui_interaction {
                log::info!(
                    "UI interaction detected for session {}. Stopping loop.",
                    session_id
                );
                let wry_handle = crate::agent::tauri_events::downcast_wry_handle(app_handle)
                    .ok_or_else(|| {
                        "continue_workflow_after_tool requires the Wry runtime".to_string()
                    })?;
                match crate::agent::workflow::settle_session_and_go_idle(
                    session_repo,
                    active_sessions,
                    proxy_manager,
                    wry_handle,
                    &crate::agent::workflow::LlmCompletionRestart,
                    &session_id,
                    None,
                    crate::agent::events::WorkflowCompletionReason::RecurringStop,
                )
                .await
                {
                    Ok(true) => return Ok(()),
                    Ok(false) => {}
                    Err(error) => {
                        log::error!(
                            "Failed to settle session {} after UI interaction stop: {}",
                            session_id,
                            error
                        );
                        return Err(error);
                    }
                }
                let attention_at = chrono::Utc::now().timestamp_millis();
                if let Err(error) = session_repo
                    .update_attention(
                        &session_id,
                        attention_at,
                        SessionAttentionReason::RecurringStop,
                    )
                    .await
                {
                    log::error!(
                        "Failed to persist recurring-stop attention for session {}: {}",
                        session_id,
                        error
                    );
                }
            } else {
                // Check status before requesting LLM completion (Defense in depth against race condition)
                {
                    let sessions = active_sessions.read().await;
                    if let Some(session) = sessions.get(&session_id) {
                        if session.metadata.status != crate::repositories::SessionStatus::Busy {
                            log::info!(
                                "Skipping workflow restart for session {} (status: {:?})",
                                session_id,
                                session.metadata.status
                            );
                            return Ok(());
                        }
                    }
                }

                // PostToolBatch hook (#3006): runs after all tool calls in the
                // batch resolve, before the next model call.
                let batch_params = crate::services::hooks::HookEnvelopeParams::new(
                    &session_id,
                    std::path::PathBuf::from("."),
                    crate::services::hooks::HookEvent::PostToolBatch,
                );
                let batch_outcome = crate::services::hooks::dispatch_hook_event(
                    crate::services::hooks::HookEvent::PostToolBatch,
                    "",
                    &batch_params,
                    &session_id,
                )
                .await;
                if let Some(ctx) = batch_outcome.joined_additional_context() {
                    crate::services::hooks::push_turn_hook_context(&session_id, &ctx);
                }
                if batch_outcome.stops_processing {
                    let stop_reason =
                        batch_outcome.stop_message("PostToolBatch hook stopped processing.");
                    let wry_handle = crate::agent::tauri_events::downcast_wry_handle(app_handle)
                        .ok_or_else(|| {
                            "continue_workflow_after_tool requires the Wry runtime".to_string()
                        })?;
                    Box::pin(crate::agent::llm::tool_execution::stop_turn_from_hook(
                        session_repo,
                        active_sessions,
                        proxy_manager,
                        wry_handle,
                        &crate::agent::workflow::LlmCompletionRestart,
                        &session_id,
                        &[],
                        &stop_reason,
                    ))
                    .await;
                    return Ok(());
                }

                // Re-check session status and cancellation after awaiting the
                // PostToolBatch hook (#3006 G1.2): a user cancel/pause while the
                // hook ran must not fall through into `request_llm_completion_with_recovery`.
                let can_continue = {
                    let sessions = active_sessions.read().await;
                    match sessions.get(&session_id) {
                        Some(session) => should_continue_after_post_tool_batch(
                            Some(&session.metadata.status),
                            session.cancellation_token.is_cancelled(),
                            session.cancel_pending.load(Ordering::SeqCst),
                        ),
                        None => false,
                    }
                };
                if !can_continue {
                    log::info!(
                        "Skipping workflow restart for session {} after PostToolBatch hook (cancelled or no longer Busy)",
                        session_id
                    );
                    return Ok(());
                }

                // Request next LLM completion
                let wry_handle = crate::agent::tauri_events::downcast_wry_handle(app_handle)
                    .ok_or_else(|| {
                        "continue_workflow_after_tool requires the Wry runtime".to_string()
                    })?;
                if let Err(e) = crate::agent::llm::request_llm_completion_with_recovery(
                    session_repo,
                    active_sessions,
                    proxy_manager,
                    wry_handle,
                    session_id,
                )
                .await
                {
                    log::error!("Failed to request LLM completion: {}", e);
                    return Err(format!("Failed to request LLM completion: {}", e));
                }
            }
        }
        Ok(Option::None) => {
            // Still waiting for other tools
        }
        Err(e) => {
            // Handle cancellation or inactive session gracefully without emitting error event or cascading into handle_llm_error
            if e == "Workflow was cancelled" || e.starts_with("Session not found") {
                log::info!(
                    "Ignoring tool result for session {} because {}",
                    session_id,
                    if e == "Workflow was cancelled" {
                        "the workflow was cancelled"
                    } else {
                        "the session is no longer active"
                    }
                );
                return Err(e);
            }

            log::error!("Error handling tool result: {}", e);
            if let Some(wry_handle) = crate::agent::tauri_events::downcast_wry_handle(app_handle) {
                if let Err(err) = crate::agent::llm::handle_llm_error(
                    session_repo,
                    active_sessions,
                    wry_handle,
                    session_id,
                    e.clone().into(),
                )
                .await
                {
                    log::error!("Failed to handle LLM error: {}", err);
                }
            }
            return Err(e);
        }
    }
    Ok(())
}

/// Pure guard checked after `PostToolBatch` returns (#3006 G1.2): only a Busy,
/// non-cancelled session may request the next LLM completion.
fn should_continue_after_post_tool_batch(
    status: Option<&SessionStatus>,
    token_cancelled: bool,
    cancel_pending: bool,
) -> bool {
    matches!(status, Some(SessionStatus::Busy)) && !token_cancelled && !cancel_pending
}

#[cfg(test)]
mod tests {
    use super::should_continue_after_post_tool_batch;
    use crate::repositories::SessionStatus;

    #[test]
    fn post_tool_batch_continue_guard_rejects_paused_or_cancelled_sessions() {
        assert!(should_continue_after_post_tool_batch(
            Some(&SessionStatus::Busy),
            false,
            false
        ));
        assert!(!should_continue_after_post_tool_batch(
            Some(&SessionStatus::Paused),
            false,
            false
        ));
        assert!(!should_continue_after_post_tool_batch(
            Some(&SessionStatus::Busy),
            true,
            false
        ));
        assert!(!should_continue_after_post_tool_batch(
            Some(&SessionStatus::Busy),
            false,
            true
        ));
        assert!(!should_continue_after_post_tool_batch(None, false, false));
    }
}
