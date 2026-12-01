use crate::agent::events::AgentEventDispatcher;
use crate::agent::llm::types::CompletionCancelRequest;
use crate::agent::state::AgentSession;
use crate::agent::tauri_events::TauriEventDispatcher;
use crate::commands::agent_commands::{CancelWorkflowOutcome, CancelWorkflowResult};
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::session_repository::SessionRepository;
use crate::repositories::SessionStatus;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::AppHandle;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelStrategy {
    /// An active workspace process was stopped. Keep the workflow alive so
    /// the failed tool result can drive the next LLM/tool step.
    CancelProcessThenContinue,
    /// Tool batch is in flight: cancel the token immediately and keep
    /// `cancel_pending` set so awaitAgent / tool loop can short-circuit, then
    /// pause at the message boundary once remaining tools are tombstoned.
    CancelToolsThenPause,
    /// No tool batch: pause the session immediately.
    StopImmediately,
}

/// Stop session processes with the process-cancel marker already set.
///
/// A killed foreground tool can return before `stop` finishes, so the marker
/// must exist before any process is signalled. It is removed again when
/// nothing was stopped.
pub async fn stop_processes_with_cancel_marker<F>(
    proxy_manager: &MCPServiceProxyManager,
    session_id: &str,
    has_pending_execution: bool,
    stop: F,
) -> usize
where
    F: std::future::Future<Output = usize>,
{
    if has_pending_execution {
        proxy_manager.mark_process_cancel_pending(session_id).await;
    }
    let killed_resources = stop.await;
    if has_pending_execution && killed_resources == 0 {
        proxy_manager.clear_process_cancel_pending(session_id).await;
    }
    killed_resources
}

pub fn classify_cancel_strategy(
    has_pending_execution: bool,
    has_active_processes: bool,
) -> CancelStrategy {
    if has_active_processes {
        CancelStrategy::CancelProcessThenContinue
    } else if has_pending_execution {
        CancelStrategy::CancelToolsThenPause
    } else {
        CancelStrategy::StopImmediately
    }
}

pub fn should_consume_cancel_at_message_boundary(cancel_pending: bool) -> bool {
    cancel_pending
}

/// A cancelled token alone can represent a stale result from a reset workflow.
/// A pending cancel, however, must be consumed at the message boundary first
/// so the session can transition to Paused instead of discarding the result
/// while it is still marked Busy.
pub fn should_discard_workflow_before_continuation(
    token_cancelled: bool,
    cancel_pending: bool,
) -> bool {
    token_cancelled && !cancel_pending
}

/// Drop every pending approval waiter so `request_approval` unblocks on cancel.
pub async fn abort_pending_tool_approvals(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) {
    let active = active_sessions.read().await;
    let Some(session) = active.get(session_id) else {
        return;
    };
    let mut approvals = session.pending_approvals.write().await;
    if approvals.is_empty() {
        return;
    }
    log::info!(
        "Aborting {} pending tool approval(s) for cancelled session {}",
        approvals.len(),
        session_id
    );
    // Dropping senders yields ChannelClosed in execute_tool_calls, which injects
    // cancel tombstones for the waiting tool call.
    approvals.clear();
}

/// Drop the pending user prompt so its waiter ends at once (#2543 requirement 6).
///
/// Stop, terminate, and delete all route here, next to
/// `abort_pending_tool_approvals`. Dropping the entry closes the oneshot channel,
/// so the caller observes `UserPromptOutcome::Stopped` immediately instead of
/// waiting out the 300 s timeout.
pub async fn abort_pending_user_prompt(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> bool {
    let active = active_sessions.read().await;
    let Some(session) = active.get(session_id) else {
        return false;
    };
    let Some(prompt) = session.pending_user_prompt.write().await.take() else {
        return false;
    };
    log::info!(
        "Aborted pending user prompt for cancelled session {} (request_id={}, {})",
        session_id,
        prompt.request_id,
        prompt.payload.describe()
    );
    true
}

/// First step of Stop: close the open user prompt, then kill the session's
/// workspace resources and return how many were killed.
///
/// The prompt goes first because a live persistent shell makes Stop a
/// process-only cancel that returns before the workflow-level cleanup runs.
pub async fn stop_user_prompt_and_session_processes(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    session_id: &str,
) -> usize {
    abort_pending_user_prompt(active_sessions, session_id).await;
    match proxy_manager.kill_session_processes(session_id).await {
        Ok(count) => count,
        Err(error) => {
            log::warn!(
                "Failed to clean up resources for cancelled session {}: {}",
                session_id,
                error
            );
            0
        }
    }
}

/// Determines whether workflow continuation should proceed after an approval channel was closed.
/// Returns true only when the session remains in active_sessions and has Busy status (e.g. cancel_workflow).
/// Returns false when the session is terminated (Idle) or removed/deleted, cleanly discarding the workflow.
pub fn should_continue_after_approval_channel_closed(status: Option<&SessionStatus>) -> bool {
    matches!(status, Some(SessionStatus::Busy))
}

/// Cancel is a no-op when the session is already inactive — no workflow to stop.
pub fn is_inactive_cancel_noop(status: &SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::Idle | SessionStatus::Paused | SessionStatus::Error
    )
}

/// Abort any in-flight frontend LLM completion for this session.
///
/// Status transitions alone must not cancel from the React side — that races with
/// legitimate turns. Cancel/terminate own the abort via the
/// `llmStreamCancelled` agent event (#2788).
async fn cancel_frontend_completion_if_pending(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    reason: &str,
) {
    let response_message_id = {
        let active = active_sessions.read().await;
        let Some(session) = active.get(session_id) else {
            return;
        };
        let mut expected = session.expected_response_id.write().await;
        expected.take()
    };

    let Some(response_message_id) = response_message_id else {
        return;
    };

    if let Err(error) = dispatcher.emit_completion_cancel(CompletionCancelRequest {
        session_id: session_id.to_string(),
        response_message_id,
        reason: reason.to_string(),
        will_retry: false,
    }) {
        log::warn!(
            "Failed to emit llmStreamCancelled for session {}: {}",
            session_id,
            error
        );
    }
}

/// This triggers the cancellation token to abort any running operations
pub async fn terminate_session(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    app_handle: &AppHandle,
    session_id: String,
) -> Result<(), String> {
    let dispatcher = TauriEventDispatcher::new(app_handle);
    terminate_session_with_dispatcher(
        session_repo,
        active_sessions,
        proxy_manager,
        &dispatcher,
        session_id,
    )
    .await
}

/// Like [`terminate_session`], with events sent through `dispatcher`.
pub async fn terminate_session_with_dispatcher(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: String,
) -> Result<(), String> {
    log::info!("Terminating workflow for session: {}", session_id);

    // Revoke the session's external wake token first (issue #2633): a
    // force-terminated session must not be woken by hooks/webhooks after
    // teardown. This is the single revoke point for every terminate path,
    // including the delete cascade in `lifecycle::deletion`, which calls
    // this function for the target and all descendants. Idempotent.
    crate::server::wake::revoke_wake_token(&session_id);

    // Abort frontend LLM first so late chunks cannot keep ThinkingBubble alive
    // after we flip the session to idle.
    cancel_frontend_completion_if_pending(
        active_sessions,
        dispatcher,
        &session_id,
        "workflow-terminated",
    )
    .await;

    // 1. Trigger cancellation token if the session is active in memory
    let session_active = {
        let active = active_sessions.read().await;
        if let Some(session) = active.get(&session_id) {
            session.cancel_pending.store(true, Ordering::SeqCst);
            session.cancellation_token.cancel();
            true
        } else {
            false
        }
    };

    // 2. Force-stop session-owned resources (persistent shell, spawnProcess
    // trees) through the still-alive proxy BEFORE destroying it, so ownership
    // is available until cleanup completes (issue #2633). Bumping the
    // execution id here rejects every late tool dispatch carried by the
    // terminated execution, whenever it reaches dispatch — it cannot lazily
    // recreate instances. Soft cancel keeps the proxy alive and uses
    // kill_session_processes only.
    let killed = proxy_manager.terminate_session_resources(&session_id).await;
    log::info!(
        "Force-stopped {} session-owned resource(s) before teardown for session: {}",
        killed,
        session_id
    );

    // Destroy proxy for this session - ALWAYS do this!
    // This prevents resource leaks (MCP processes) even if the session wasn't active
    // (e.g. failed resume or already closed in memory but proxy still exists).
    proxy_manager.destroy_proxy(&session_id).await;
    log::info!("Destroyed MCP proxy for session: {}", session_id);
    // Reload keeps this state across proxies; only terminate and delete end it.
    crate::mcp::builtin::workspace::release_session_workspace_state(&session_id);

    // 3. Update status to idle in DB (and memory if active)
    // We ignore error here for inactive sessions to ensure best-effort cleanup
    let _ = crate::agent::lifecycle::update_session_status_with_dispatcher(
        session_repo,
        active_sessions,
        dispatcher,
        &session_id,
        SessionStatus::Idle,
    )
    .await;

    // 4. Cleanup memory state if active
    if session_active {
        let mut active = active_sessions.write().await;
        if let Some(session) = active.get_mut(&session_id) {
            // Reset cancellation state so a later inject/start_workflow on this
            // session is not treated as still cancelled.
            session.cancel_pending.store(false, Ordering::SeqCst);
            session.cancellation_token = CancellationToken::new();
            // Terminate aborts any open tool batch; clear the marker so later
            // injects cannot park forever on a ghost PendingToolExecution.
            if let Some(pending) = session.pending_execution.take() {
                if !pending.deferred_history_append.is_empty() {
                    log::warn!(
                        "Discarding {} deferred history message(s) on terminate for session {}",
                        pending.deferred_history_append.len(),
                        session_id
                    );
                }
            }
        }
    }

    // Abort pending approvals AFTER status is Idle and pending_execution is cleared.
    // The woken waiter must observe Idle in active_sessions so should_continue_after_approval_channel_closed
    // discards continuation instead of racing into a boundary pause or another LLM turn.
    abort_pending_tool_approvals(active_sessions, &session_id).await;

    // The user prompt blocks the turn, so terminate drops it like approvals.
    abort_pending_user_prompt(active_sessions, &session_id).await;

    // Hard terminate drops waiting prompts; soft cancel preserves them.
    discard_pending_events(active_sessions, &session_id).await;

    // 5. Emit workflow stopped event
    let event = crate::agent::events::AgentEvent::WorkflowCompleted {
        session_id: session_id.clone(),
        reason: crate::agent::events::WorkflowCompletionReason::Terminated,
        stop_reason: None,
    };
    dispatcher
        .emit_agent_event(event)
        .map_err(|e| format!("Failed to emit event: {}", e))?;

    log::info!("Terminated workflow for session: {}", session_id);

    if !session_active {
        // Return error for non-active sessions to maintain backward compatibility with callers
        // that expect to know if the session was not in memory, but AFTER cleanup.
        return Err(format!("Session not found: {}", session_id));
    }

    Ok(())
}

/// Cancel a running workflow
/// This triggers the cancellation token to abort any running operations
pub async fn cancel_workflow(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    app_handle: &AppHandle,
    session_id: String,
) -> Result<CancelWorkflowResult, String> {
    log::info!("Cancelling workflow for session: {}", session_id);

    // Determine whether tools are mid-batch (pause after tombstones) or idle
    // (pause immediately). An active workspace process is handled separately
    // so its failure can return to the workflow and trigger the next step.
    let (has_pending_execution, current_status) = {
        let active = active_sessions.read().await;
        let session = active
            .get(&session_id)
            .ok_or_else(|| format!("Session not found: {}", session_id))?;
        (
            session.pending_execution.is_some(),
            session.metadata.status.clone(),
        )
    };

    // Idle/Paused/Error: nothing to cancel. Still abort a stale frontend LLM
    // completion if one is registered, but do not force a Paused transition or
    // contend on status locks — that races with `/clear` (reset_session) and
    // falsely leaves Cancel UI armed while the session is already inactive.
    if is_inactive_cancel_noop(&current_status) {
        cancel_frontend_completion_if_pending(
            active_sessions,
            &TauriEventDispatcher::new(app_handle),
            &session_id,
            "workflow-cancel-noop-inactive",
        )
        .await;
        log::info!(
            "Cancel requested for session {} while {:?} — no running workflow to stop",
            session_id,
            current_status
        );
        return Ok(CancelWorkflowResult {
            outcome: CancelWorkflowOutcome::NoActiveWork,
            stopped_resources: 0,
        });
    }

    let killed_resources = stop_processes_with_cancel_marker(
        proxy_manager,
        &session_id,
        has_pending_execution,
        stop_user_prompt_and_session_processes(active_sessions, proxy_manager, &session_id),
    )
    .await;

    if classify_cancel_strategy(has_pending_execution, killed_resources > 0)
        == CancelStrategy::CancelProcessThenContinue
    {
        log::info!(
            "Cancelled {} active workspace resource(s) for session {}; workflow continues",
            killed_resources,
            session_id
        );
        return Ok(CancelWorkflowResult {
            outcome: CancelWorkflowOutcome::ProcessStopped,
            stopped_resources: killed_resources,
        });
    }

    // No active workspace process was found, so this is a workflow cancel.
    // Signal cancellation immediately, including mid tool-batch.
    {
        let active = active_sessions.read().await;
        if let Some(session) = active.get(&session_id) {
            session.cancel_pending.store(true, Ordering::SeqCst);
            session.cancellation_token.cancel();
        }
    }

    abort_pending_tool_approvals(active_sessions, &session_id).await;

    // SP6: wake awaitAgent/pollProcess waiters suspended in this session's tools.
    crate::state::get_session_bus().notify_status_change(&session_id);

    cancel_frontend_completion_if_pending(
        active_sessions,
        &TauriEventDispatcher::new(app_handle),
        &session_id,
        "workflow-cancelled",
    )
    .await;

    if classify_cancel_strategy(has_pending_execution, false)
        == CancelStrategy::CancelToolsThenPause
    {
        log::info!(
            "Cancel requested for session {} during tool batch — token cancelled; remaining tools will be tombstoned",
            session_id
        );
        // Keep cancel_pending=true so awaitAgent short-circuits and
        // continue_workflow_after_tool can pause at the message boundary after
        // execute_tool_calls injects cancel tombstones for unfinished calls.
        // Waiting prompts stay in the durable FIFO queue.
        return Ok(CancelWorkflowResult {
            outcome: CancelWorkflowOutcome::WorkflowPaused,
            stopped_resources: 0,
        });
    }

    // No in-flight tool-call batch: stop immediately and leave the workflow paused
    // so the user can explicitly resume from the current stack.
    crate::agent::lifecycle::update_session_status(
        session_repo,
        active_sessions,
        app_handle,
        &session_id,
        SessionStatus::Paused,
    )
    .await?;

    let mut active = active_sessions.write().await;
    if let Some(session) = active.get_mut(&session_id) {
        session.cancel_pending.store(false, Ordering::SeqCst);
        // Token already cancelled above; do NOT replace with a fresh one yet.
        // The cancelled state persists until start_workflow explicitly resets it.
    }
    drop(active);

    let event = crate::agent::events::AgentEvent::WorkflowCompleted {
        session_id: session_id.clone(),
        reason: crate::agent::events::WorkflowCompletionReason::Cancelled,
        stop_reason: None,
    };
    TauriEventDispatcher::from_handle(app_handle)
        .emit_agent_event(event)
        .map_err(|e| format!("Failed to emit event: {}", e))?;

    log::info!("Cancelled workflow for session: {}", session_id);
    Ok(CancelWorkflowResult {
        outcome: CancelWorkflowOutcome::WorkflowPaused,
        stopped_resources: killed_resources,
    })
}

pub(crate) async fn discard_pending_events(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) {
    if let Err(e) =
        crate::agent::pending_queue::discard_all_pending_messages(active_sessions, None, session_id)
            .await
    {
        log::error!(
            "Failed to discard pending messages for session {}: {}",
            session_id,
            e
        );
    }
}
