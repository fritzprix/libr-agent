//! Global scheduled task execution and pinned session resolution.

use std::collections::HashSet;

use crate::agent::{AgentConfig, AgentSessionManager};
use crate::repositories::{AssistantRepository, ScheduledTaskRepository, SessionRepository};
use crate::state::{
    get_active_sessions, get_assistant_repository, get_scheduled_task_repository,
    get_session_repository,
};

use super::cron_next::compute_next_run_for_schedule_timezone;
use super::workspace_override::sync_task_workspace_override;
use super::{deferral_reason, inject_scheduled_message, is_session_busy, sync_execution_mode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskSessionResolution {
    ReuseActive(String),
    ResumePersisted(String),
    Create(String),
}

/// Decide how a scheduled task should obtain its execution session.
///
/// Resolution order:
/// 1. Reuse the session immediately if it is already active in memory.
/// 2. Resume the exact pinned session if it exists in the persistent repository.
/// 3. Otherwise create a session. When a task already has a pinned session ID,
///    keep using that same ID so pinning remains stable.
pub async fn resolve_task_session_resolution(
    task_session_id: Option<&str>,
    active_session_ids: &HashSet<String>,
    session_repo: &dyn SessionRepository,
) -> Result<TaskSessionResolution, String> {
    let Some(session_id) = task_session_id else {
        return Ok(TaskSessionResolution::Create(
            crate::utils::session_id::generate_session_id(),
        ));
    };

    if active_session_ids.contains(session_id) {
        return Ok(TaskSessionResolution::ReuseActive(session_id.to_string()));
    }

    if session_repo
        .get_session(session_id)
        .await
        .map_err(|e| format!("Failed to load pinned session {session_id}: {e}"))?
        .is_some()
    {
        return Ok(TaskSessionResolution::ResumePersisted(
            session_id.to_string(),
        ));
    }

    Ok(TaskSessionResolution::Create(session_id.to_string()))
}

pub(super) async fn execute_global_task(
    manager: &AgentSessionManager,
    task: &crate::entity::scheduled_task::Model,
    now_ms: i64,
) -> Result<(), String> {
    let cron_expression = task.cron_expression.as_deref().ok_or_else(|| {
        format!(
            "GLOBAL task '{}' ({}) is missing a cron expression",
            task.name, task.id
        )
    })?;

    // ── 1. Build AgentConfig from stored assistant ────────────────────────────
    let assistant = get_assistant_repository()
        .get_assistant(&task.assistant_id)
        .await
        .map_err(|e| format!("DB error loading assistant: {e}"))?
        .ok_or_else(|| format!("Assistant {} not found", task.assistant_id))?;

    let agent_config = AgentConfig::from_json(&assistant.config)?;

    let agent_config = AgentConfig {
        id: Some(task.assistant_id.clone()),
        name: assistant.name.clone(),
        ..agent_config
    };

    // ── 2. Resolve session (create on first run OR after session loss) ──────────
    let active_sessions = get_active_sessions();

    let active_session_ids = {
        let sessions = active_sessions.read().await;
        sessions.keys().cloned().collect::<HashSet<_>>()
    };
    let session_repo = get_session_repository();
    let resolution = resolve_task_session_resolution(
        task.session_id.as_deref(),
        &active_session_ids,
        session_repo,
    )
    .await?;

    let (session_id, is_new_session) = match resolution {
        TaskSessionResolution::ReuseActive(sid) => {
            if let Err(e) = sync_execution_mode(manager, &sid, task.execution_mode()).await {
                log::warn!(
                    "⏰ Failed to sync execution mode for existing session {}: {}",
                    sid,
                    e
                );
            }
            (sid, false)
        }
        TaskSessionResolution::ResumePersisted(sid) => {
            manager.resume_session(&sid).await?;
            if let Err(e) = sync_execution_mode(manager, &sid, task.execution_mode()).await {
                log::warn!(
                    "⏰ Failed to sync execution mode for resumed session {}: {}",
                    sid,
                    e
                );
            }
            (sid, false)
        }
        TaskSessionResolution::Create(sid) => {
            // #3265: store the task name as-is; the sidebar marks task-owned
            // sessions with a CalendarClock icon instead of a name prefix.
            let task_name = task.name.clone();
            manager
                .create_session(
                    sid.clone(),
                    Some(task_name),
                    None,
                    None,
                    agent_config.clone(),
                )
                .await?;

            if let Err(e) = sync_execution_mode(manager, &sid, task.execution_mode()).await {
                log::warn!(
                    "⏰ Failed to set execution mode for new session {}: {}",
                    sid,
                    e
                );
            }
            (sid, true)
        }
    };

    if is_session_busy(active_sessions, &session_id, &task.name, task.id.as_str()).await {
        let next_run_at = compute_next_run_for_schedule_timezone(
            cron_expression,
            now_ms,
            &task.schedule_timezone,
        )?;
        let repo = get_scheduled_task_repository();
        repo.record_run(&task.id, None, now_ms, next_run_at)
            .await
            .map_err(|e| format!("Failed to record skipped run: {e}"))?;
        return Ok(());
    }

    let repo = get_scheduled_task_repository();
    sync_task_workspace_override(
        repo,
        &task.id,
        &task.name,
        &session_id,
        task.workspace_override.as_deref(),
        true, // task-owned session: match task workspace config
    )
    .await?;

    let outcome = inject_scheduled_message(manager, &session_id, task).await?;

    let next_run_at =
        compute_next_run_for_schedule_timezone(cron_expression, now_ms, &task.schedule_timezone)?;
    let new_session_id = is_new_session.then_some(session_id.clone());
    repo.record_run(&task.id, new_session_id, now_ms, next_run_at)
        .await
        .map_err(|e| format!("Failed to record run: {e}"))?;

    if outcome.workflow_started {
        log::info!("⏰ Triggered scheduled task '{}'", task.name);
    } else {
        log::info!(
            "⏰ Scheduled task '{}' message queued for session {} without starting a workflow ({})",
            task.name,
            session_id,
            deferral_reason(&outcome),
        );
    }
    Ok(())
}
