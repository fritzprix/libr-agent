//! Session-callback scheduled task execution, orphan cleanup, and finalization.

use std::collections::HashSet;

use crate::agent::AgentSessionManager;
use crate::models::chat::Message;
use crate::repositories::{ScheduledTaskRepository, SessionRepository};
use crate::scheduled::is_one_shot_task;
use crate::state::{get_active_sessions, get_scheduled_task_repository, get_session_repository};

use super::cron_next::compute_next_run_for_schedule_timezone;
use super::workspace_override::sync_task_workspace_override;
use super::{
    deferral_reason, inject_scheduled_message_with_injector, is_session_busy, sync_execution_mode,
};

pub(super) async fn execute_session_callback_with_injector<F, Fut>(
    manager: Option<&AgentSessionManager>,
    task: &crate::entity::scheduled_task::Model,
    now_ms: i64,
    inject_fn: F,
) -> Result<(), String>
where
    F: FnOnce(String, Message) -> Fut,
    Fut: std::future::Future<
        Output = Result<crate::agent::session_manager::MessageInjectionOutcome, String>,
    >,
{
    let session_id = task.session_id.as_deref().ok_or_else(|| {
        format!(
            "SESSION task '{}' ({}) is missing a pinned session_id",
            task.name, task.id
        )
    })?;

    let active_sessions = get_active_sessions();
    let active_session_ids = {
        let sessions = active_sessions.read().await;
        sessions.keys().cloned().collect::<HashSet<_>>()
    };
    let session_repo = get_session_repository();

    let session_exists_in_repo = session_repo
        .get_session(session_id)
        .await
        .map_err(|e| format!("Failed to load session {session_id}: {e}"))?
        .is_some();

    if !active_session_ids.contains(session_id) && !session_exists_in_repo {
        let repo = get_scheduled_task_repository();
        delete_orphaned_session_callback(repo, task, session_id).await?;
        return Ok(());
    }

    if let Some(manager) = manager {
        if !active_session_ids.contains(session_id) {
            manager.resume_session(session_id).await?;
        }

        if let Err(e) = sync_execution_mode(manager, session_id, task.execution_mode()).await {
            log::warn!(
                "⏰ Failed to sync execution mode for session callback {}: {}",
                session_id,
                e
            );
        }
    }

    if is_session_busy(active_sessions, session_id, &task.name, task.id.as_str()).await {
        if is_one_shot_task(&task.cron_expression) {
            log::info!(
                "⏰ SESSION one-shot '{}' ({}) skipped — session {} is busy; \
                 will retry on the next scheduler tick",
                task.name,
                task.id,
                session_id
            );
        } else {
            let cron_expression = task.cron_expression.as_deref().ok_or_else(|| {
                format!(
                    "SESSION recurring task '{}' ({}) is missing a cron expression",
                    task.name, task.id
                )
            })?;
            let next_run_at = compute_next_run_for_schedule_timezone(
                cron_expression,
                now_ms,
                &task.schedule_timezone,
            )?;
            let repo = get_scheduled_task_repository();
            repo.record_run(&task.id, None, now_ms, next_run_at)
                .await
                .map_err(|e| format!("Failed to record skipped SESSION run: {e}"))?;
        }
        return Ok(());
    }

    let repo = get_scheduled_task_repository();
    sync_task_workspace_override(
        repo,
        &task.id,
        &task.name,
        session_id,
        task.workspace_override.as_deref(),
        false, // pinned user session: never wipe its override when task has none
    )
    .await?;

    let outcome = inject_scheduled_message_with_injector(session_id, task, inject_fn).await?;

    finalize_session_callback_schedule(repo, task, now_ms).await?;

    if outcome.workflow_started {
        log::info!("⏰ Triggered SESSION callback '{}'", task.name);
    } else {
        log::info!(
            "⏰ SESSION callback '{}' message queued for session {} without starting a workflow ({})",
            task.name,
            session_id,
            deferral_reason(&outcome),
        );
    }
    Ok(())
}

/// Delete a SESSION callback whose pinned session no longer exists.
pub async fn delete_orphaned_session_callback(
    repo: &dyn ScheduledTaskRepository,
    task: &crate::entity::scheduled_task::Model,
    session_id: &str,
) -> Result<(), String> {
    repo.delete_scheduled_task(&task.id)
        .await
        .map_err(|e| format!("Failed to delete orphaned SESSION task {}: {e}", task.id))?;
    log::warn!(
        "⏰ SESSION task '{}' ({}) deleted — target session {} no longer exists",
        task.name,
        task.id,
        session_id
    );
    Ok(())
}

/// After a SESSION callback message was injected, finalize the schedule row:
/// one-shots are deleted; recurring tasks advance `next_run_at`.
pub async fn finalize_session_callback_schedule(
    repo: &dyn ScheduledTaskRepository,
    task: &crate::entity::scheduled_task::Model,
    now_ms: i64,
) -> Result<(), String> {
    if is_one_shot_task(&task.cron_expression) {
        repo.delete_scheduled_task(&task.id).await.map_err(|e| {
            format!(
                "Failed to delete completed one-shot SESSION task {}: {e}",
                task.id
            )
        })?;
        return Ok(());
    }

    let cron_expression = task.cron_expression.as_deref().ok_or_else(|| {
        format!(
            "SESSION recurring task '{}' ({}) is missing a cron expression",
            task.name, task.id
        )
    })?;
    let next_run_at =
        compute_next_run_for_schedule_timezone(cron_expression, now_ms, &task.schedule_timezone)?;
    repo.record_run(&task.id, None, now_ms, next_run_at)
        .await
        .map_err(|e| format!("Failed to record SESSION run: {e}"))?;
    Ok(())
}
