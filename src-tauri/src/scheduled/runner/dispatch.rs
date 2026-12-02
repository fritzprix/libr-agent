//! Due-task scheduler loop, execution claim coordination, and mode dispatch.

use tauri::{AppHandle, Manager};
use uuid::Uuid;

use crate::agent::AgentSessionManager;
use crate::repositories::{ScheduledTaskRepository, SessionRepository};
use crate::scheduled::is_session_task;
use crate::state::get_scheduled_task_repository;

use super::cron_next::reconcile_stale_future_next_runs;
use super::global_exec::execute_global_task;
use super::session_callback::execute_session_callback_with_injector;

/// How long an in-flight execution claim survives before another process may
/// take it over (#2857). Far larger than the execution window (session
/// resolve/create + message inject), and only relevant for a crashed holder.
const RUN_CLAIM_TTL_MS: i64 = 10 * 60 * 1000;

/// This process's scheduler identity for execution claims (#2857). One run
/// id per backend process, created lazily on the first due tick.
fn scheduler_run_id() -> &'static str {
    static RUN_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    RUN_ID.get_or_init(|| Uuid::new_v4().to_string())
}

/// Execute all tasks whose `next_run_at <= now_ms`.
///
/// Every GUI process on a profile runs its own scheduler, so each due task
/// is claimed in the shared profile DB before it fires (#2857): only the
/// process whose conditional claim lands executes the task, the others
/// skip it and wait for the next tick. The claim is released right after
/// the run (success or failure); a crashed holder loses it once its expiry
/// lapses, so the task is never stranded.
pub async fn execute_due_tasks(app_handle: &AppHandle, now_ms: i64) -> Result<(), String> {
    let manager: tauri::State<'_, AgentSessionManager> = app_handle.state();
    let session_repo = manager.session_repo_arc();
    let active_sessions = manager.active_sessions_arc();
    let proxy_manager = manager.proxy_manager_arc();
    let dispatcher = crate::agent::tauri_events::TauriEventDispatcher::from_handle(app_handle);
    execute_due_tasks_with_dispatcher(
        Some(&manager),
        &session_repo,
        &active_sessions,
        &proxy_manager,
        &dispatcher,
        now_ms,
    )
    .await
}

/// Dispatcher-injected core of [`execute_due_tasks`].
pub async fn execute_due_tasks_with_dispatcher(
    manager: Option<&AgentSessionManager>,
    session_repo: &std::sync::Arc<dyn SessionRepository>,
    active_sessions: &std::sync::Arc<
        tokio::sync::RwLock<std::collections::HashMap<String, crate::agent::state::AgentSession>>,
    >,
    proxy_manager: &std::sync::Arc<crate::mcp::MCPServiceProxyManager>,
    dispatcher: &dyn crate::agent::events::AgentEventDispatcher,
    now_ms: i64,
) -> Result<(), String> {
    let repo = get_scheduled_task_repository();
    reconcile_stale_future_next_runs(repo, now_ms).await;
    let due = repo
        .list_due_tasks(now_ms)
        .await
        .map_err(|e| format!("Failed to load due tasks: {e}"))?;

    if due.is_empty() {
        return Ok(());
    }

    let run_id = scheduler_run_id();

    for task in due {
        let claimed = match repo
            .try_claim_run(&task.id, run_id, now_ms, now_ms + RUN_CLAIM_TTL_MS)
            .await
        {
            Ok(true) => true,
            Ok(false) => {
                log::info!(
                    "⏰ Scheduled task '{}' ({}) is claimed by another process; skipping this tick",
                    task.name,
                    task.id
                );
                false
            }
            Err(e) => {
                log::error!(
                    "⏰ Failed to claim scheduled task '{}' ({}) for execution: {}; skipping this tick",
                    task.name,
                    task.id,
                    e
                );
                false
            }
        };
        if !claimed {
            continue;
        }

        let result = execute_task_with_dispatcher(
            manager,
            session_repo,
            active_sessions,
            proxy_manager,
            dispatcher,
            &task,
            now_ms,
        )
        .await;

        if let Err(e) = repo.release_run_claim(&task.id, run_id).await {
            log::warn!(
                "⏰ Failed to release execution claim for scheduled task '{}' ({}): {}",
                task.name,
                task.id,
                e
            );
        }

        if let Err(e) = result {
            log::error!(
                "⏰ Failed to execute scheduled task '{}' ({}): {}",
                task.name,
                task.id,
                e
            );
        }
    }

    Ok(())
}

async fn execute_task_with_dispatcher(
    manager: Option<&AgentSessionManager>,
    session_repo: &std::sync::Arc<dyn SessionRepository>,
    active_sessions: &std::sync::Arc<
        tokio::sync::RwLock<std::collections::HashMap<String, crate::agent::state::AgentSession>>,
    >,
    proxy_manager: &std::sync::Arc<crate::mcp::MCPServiceProxyManager>,
    dispatcher: &dyn crate::agent::events::AgentEventDispatcher,
    task: &crate::entity::scheduled_task::Model,
    now_ms: i64,
) -> Result<(), String> {
    if is_session_task(&task.task_category) {
        execute_session_callback_with_injector(
            manager,
            task,
            now_ms,
            |session_id, message| async move {
                if let Some(manager) = manager {
                    manager.inject_messages(session_id, vec![message]).await
                } else {
                    crate::agent::session_manager::inject_messages_with_dispatcher(
                        session_repo,
                        active_sessions,
                        proxy_manager,
                        dispatcher,
                        session_id,
                        vec![message],
                    )
                    .await
                }
            },
        )
        .await
    } else {
        let manager = manager.ok_or_else(|| {
            format!(
                "Global scheduled task '{}' ({}) requires an AgentSessionManager",
                task.name, task.id
            )
        })?;
        execute_global_task(manager, task, now_ms).await
    }
}
