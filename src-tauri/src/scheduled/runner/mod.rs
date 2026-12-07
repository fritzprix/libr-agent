//! Scheduled task runner.
//!
//! For each due task:
//!  1. Load the assistant to build `AgentConfig`
//!  2. Look up (or create) the reused session
//!  3. Check if the session is busy — skip silently if so
//!  4. Inject the task message as a user turn and trigger the workflow
//!  5. Record the run and compute the next fire time

mod cron_next;
mod dispatch;
mod global_exec;
mod session_callback;
mod workspace_override;

pub use cron_next::{
    compute_next_run, compute_next_run_for_schedule_timezone, compute_next_run_for_timezone,
};
pub use dispatch::{execute_due_tasks, execute_due_tasks_with_dispatcher};
pub use global_exec::{resolve_task_session_resolution, TaskSessionResolution};
pub use session_callback::{delete_orphaned_session_callback, finalize_session_callback_schedule};
pub use workspace_override::sync_task_workspace_override;

use uuid::Uuid;

use crate::agent::AgentSessionManager;
use crate::execution_mode::ExecutionMode;
use crate::mcp::types::MCPContent;
use crate::models::chat::{Message, MessageSource};

/// Sync execution mode from task config to session, preserving user overrides.
///
/// Priority: unsafe > yolo > normal
/// - If task wants unsafe → always set (highest privilege)
/// - If task wants yolo → skip if session already unsafe, otherwise apply yolo
/// - If task wants normal → skip entirely, preserve whatever user set
pub(super) async fn sync_execution_mode(
    manager: &AgentSessionManager,
    session_id: &str,
    task_mode: ExecutionMode,
) -> Result<(), String> {
    match task_mode {
        ExecutionMode::Normal => {
            log::info!(
                "⏰ Task config=normal for session {}, preserving current mode",
                session_id
            );
        }
        ExecutionMode::Unsafe => {
            if manager.get_execution_mode(session_id).await != ExecutionMode::Unsafe {
                manager
                    .set_execution_mode(session_id, ExecutionMode::Unsafe)
                    .await?;
            }
        }
        ExecutionMode::Yolo => {
            let current = manager.get_execution_mode(session_id).await;
            if current == ExecutionMode::Unsafe {
                log::info!(
                    "⏰ Session {} executionMode=unsafe overrides task yolo config, skipping",
                    session_id
                );
            } else if current != ExecutionMode::Yolo {
                manager
                    .set_execution_mode(session_id, ExecutionMode::Yolo)
                    .await?;
            }
        }
    }
    Ok(())
}

pub(super) async fn is_session_busy(
    active_sessions: &std::sync::Arc<
        tokio::sync::RwLock<std::collections::HashMap<String, crate::agent::state::AgentSession>>,
    >,
    session_id: &str,
    task_name: &str,
    task_id: &str,
) -> bool {
    let sessions = active_sessions.read().await;
    if let Some(session) = sessions.get(session_id) {
        if session.is_running {
            log::info!(
                "⏰ Skipping task '{}' ({}) — session {} is busy",
                task_name,
                task_id,
                session_id
            );
            return true;
        }
    }
    false
}

/// Clear planning goal/todo/scratchpad for a session without wiping messages or other state.
///
/// This is intentionally narrower than `/clear` (`reset_session` / `AgentSession::clear`).
/// Delegates to [`crate::agent::planning_reset::clear_planning_session_state`].
async fn clear_planning_state_only(session_id: &str) -> Result<(), String> {
    crate::agent::planning_reset::clear_planning_session_state(session_id).await
}

/// Human-readable reason a scheduled injection deferred starting a workflow
/// (#3131 G1.3). `None` when the outcome did not start but carried no reason
/// (should not happen; logged as unknown).
pub(super) fn deferral_reason(
    outcome: &crate::agent::session_manager::MessageInjectionOutcome,
) -> &'static str {
    outcome
        .deferred_reason
        .map(|reason| reason.as_str())
        .unwrap_or("unknown reason")
}

pub(super) async fn inject_scheduled_message(
    manager: &AgentSessionManager,
    session_id: &str,
    task: &crate::entity::scheduled_task::Model,
) -> Result<crate::agent::session_manager::MessageInjectionOutcome, String> {
    inject_scheduled_message_with_injector(session_id, task, |session_id, message| async move {
        manager.inject_messages(session_id, vec![message]).await
    })
    .await
}

pub(super) async fn inject_scheduled_message_with_injector<F, Fut>(
    session_id: &str,
    task: &crate::entity::scheduled_task::Model,
    inject_fn: F,
) -> Result<crate::agent::session_manager::MessageInjectionOutcome, String>
where
    F: FnOnce(String, Message) -> Fut,
    Fut: std::future::Future<
        Output = Result<crate::agent::session_manager::MessageInjectionOutcome, String>,
    >,
{
    if task.reset_planning_state {
        clear_planning_state_only(session_id).await?;
    }

    let now_ts = chrono::Utc::now().timestamp_millis();
    let user_message = Message {
        id: Uuid::new_v4().to_string(),
        session_id: session_id.to_string(),
        role: "user".to_string(),
        content: vec![MCPContent::Text {
            text: task.message.clone(),
        }],
        tool_calls: None,
        tool_call_id: None,
        is_streaming: None,
        thinking: None,
        thinking_signature: None,
        assistant_id: Some(task.assistant_id.clone()),
        usage: None,
        prompt_tokens: None,
        attachments: None,
        tool_use: None,
        created_at: now_ts,
        updated_at: now_ts,
        source: Some(MessageSource::ScheduledTask),
        error: None,
        metadata: None,
    };

    // Whether the injection started a workflow, or which guard deferred it
    // (callers must not log "Triggered" when it only queued, #3131 G1.3).
    inject_fn(session_id.to_string(), user_message).await
}
