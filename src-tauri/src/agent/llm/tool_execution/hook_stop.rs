//! Hook-stop settlement (#3004): finish a turn stopped by a hook's
//! `continue: false`, labeling remaining batch calls through the shared
//! settlement code.

use super::approval::ToolExecutionContext;
use super::results::error_result;
use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::AgentSession;
use crate::agent::tauri_events::TauriEventDispatcher;
use crate::agent::types::ToolCall;
use crate::commands::agent_commands::ToolExecutionResult;
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::SessionRepository;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::AppHandle;
use tokio::sync::RwLock;

/// Tool result recorded for remaining batch calls skipped after a hook returned
/// `continue: false` (#3004 G2.1).
fn hook_stopped_remaining_tool_result(stop_reason: &str) -> ToolExecutionResult {
    error_result(format!(
        "Skipped because hook stopped processing: {stop_reason}"
    ))
}

/// Finish a turn stopped by a `PreToolUse` / `PostToolUse` hook (`continue: false`,
/// #3004 G2.1/G3.2): label remaining calls as stopped by hook, then end the turn
/// through the **shared settlement code** so queued prompts keep draining and the
/// `Stop` hook decision is made there (a hook already stopped this turn, so it does
/// not run) — and so `WorkflowCompleted` carries `stopReason` for the UI to show on
/// a non-error end of turn (#3004 G3.1).
///
/// `pub` so the integration test can drive the production stop path (#3004 G2.2).
#[allow(clippy::too_many_arguments)]
pub async fn stop_turn_from_hook<R: tauri::Runtime>(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    app_handle: &AppHandle<R>,
    restart: &dyn crate::agent::workflow::WorkflowRestart<R>,
    session_id: &str,
    remaining: &[ToolCall],
    stop_reason: &str,
) {
    // Capture user cancel BEFORE submitting remaining results (#3004 G2.2):
    // completing the batch inside `continue_after_tool` consumes `cancel_pending`
    // and transitions status to `Paused`, which would otherwise hide the cancel
    // from the check below.
    let user_cancelled_before = {
        let sessions = active_sessions.read().await;
        sessions.get(session_id).is_some_and(|session| {
            session.cancel_pending.load(Ordering::SeqCst)
                || session.metadata.status == crate::repositories::SessionStatus::Paused
        })
    };

    // Same execution id as the stopped batch: this context only submits
    // tombstone results (#3131 G1.1).
    let workflow_execution = {
        let sessions = active_sessions.read().await;
        sessions
            .get(session_id)
            .map(|session| session.workflow_execution.load(Ordering::SeqCst))
            .unwrap_or(0)
    };

    let context = ToolExecutionContext {
        session_repo,
        active_sessions,
        proxy_manager,
        app_handle,
        session_id,
        workflow_execution,
    };
    for tool_call in remaining {
        context
            .continue_after_tool(
                &tool_call.id,
                hook_stopped_remaining_tool_result(stop_reason),
                "hook-stopped remaining tool call",
            )
            .await;
    }

    let user_cancelled = {
        let mut sessions = active_sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            if user_cancelled_before
                || session.cancel_pending.load(Ordering::SeqCst)
                || session.metadata.status == crate::repositories::SessionStatus::Paused
            {
                true
            } else {
                // The caller cancelled this turn's `cancellation_token`, but
                // settlement below may drain a queued prompt into a brand-new
                // turn. Reset exactly like `start_workflow` does so the
                // continuation starts clean (#3004 G4.1).
                crate::agent::workflow::reset_session_execution_state(session).await;
                false
            }
        } else {
            user_cancelled_before
        }
    };
    // No execution-id bump here (#3131 G1.1 refinement): a hook-stopped turn's
    // continuation (pending drain → `LlmCompletionRestart`) does not pass
    // through an explicit entry point, so bumping the manager id without
    // updating the session's `workflow_execution` would reject the
    // continuation's own dispatches. The workflow execution id changes only
    // at explicit entries (start / resume / message inject, which also record
    // it on the session) and at terminate/delete (which deliberately leave the
    // session's field stale so the terminated execution's carried dispatches
    // are rejected).
    let dispatcher = TauriEventDispatcher::from_handle(app_handle);
    if user_cancelled {
        crate::services::hooks::reset_stop_hook_continuations(session_id);
        if let Err(error) = crate::agent::lifecycle::update_session_status(
            session_repo,
            active_sessions,
            app_handle,
            session_id,
            crate::repositories::SessionStatus::Paused,
        )
        .await
        {
            log::error!(
                "Failed to settle user-cancelled session {session_id} to Paused after hook stop: {error}"
            );
        }
        if let Err(error) =
            dispatcher.emit_agent_event(crate::agent::events::AgentEvent::WorkflowCompleted {
                session_id: session_id.to_string(),
                reason: crate::agent::events::WorkflowCompletionReason::Cancelled,
                stop_reason: None,
            })
        {
            log::error!(
                "Failed to emit Cancelled WorkflowCompleted for session {session_id}: {error}"
            );
        }
        return;
    }
    if let Err(error) = crate::agent::workflow::settle_session_and_go_idle_with_dispatcher(
        session_repo,
        active_sessions,
        proxy_manager,
        app_handle,
        restart,
        &dispatcher,
        session_id,
        None,
        crate::agent::events::WorkflowCompletionReason::Natural,
        Some(stop_reason),
    )
    .await
    {
        log::error!("Failed to settle session {session_id} to Idle after hook stop: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::hook_stopped_remaining_tool_result;

    #[test]
    fn hook_stopped_remaining_tool_result_labels_hook_stop_not_user_cancel() {
        let res = hook_stopped_remaining_tool_result("budget exhausted");
        assert!(res.is_error);
        assert!(res.cancellation.is_none());
        assert_eq!(
            res.error.as_deref(),
            Some("Skipped because hook stopped processing: budget exhausted")
        );
    }
}
