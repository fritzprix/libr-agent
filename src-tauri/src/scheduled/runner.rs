//! Scheduled task runner.
//!
//! For each due task:
//!  1. Load the assistant to build `AgentConfig`
//!  2. Look up (or create) the reused session
//!  3. Check if the session is busy — skip silently if so
//!  4. Inject the task message as a user turn and trigger the workflow
//!  5. Record the run and compute the next fire time

use std::collections::HashSet;
use std::path::Path;
use std::str::FromStr;

use chrono::TimeZone;
use cron::Schedule;
use tauri::AppHandle;
use uuid::Uuid;

use crate::agent::{AgentConfig, AgentSessionManager};
use crate::execution_mode::ExecutionMode;
use crate::mcp::types::MCPContent;
use crate::models::chat::{Message, MessageSource};
use crate::repositories::{
    AssistantRepository, ScheduledTaskRepository, SessionRepository, UpdateScheduledTaskParams,
};
use crate::scheduled::{is_one_shot_task, is_session_task, ScheduleTimezone};
use crate::services::WorkspaceService;
use crate::state::{
    get_active_sessions, get_assistant_repository, get_scheduled_task_repository,
    get_session_repository,
};
use tauri::Manager;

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

fn is_stale_workspace_override(path: &str) -> bool {
    !Path::new(path).is_dir()
}

/// Apply a scheduled task's workspace override onto a session.
///
/// When `workspace_override` is `Some` and the path is stale, clear both the
/// session override and the task field. When it is `None`, behavior depends on
/// `clear_when_absent`:
/// - `true` (task-owned sessions): cancel any session override so config matches
/// - `false` (SESSION callbacks): leave the pinned user session's override alone
pub async fn sync_task_workspace_override(
    repo: &dyn ScheduledTaskRepository,
    task_id: &str,
    task_name: &str,
    session_id: &str,
    workspace_override: Option<&str>,
    clear_when_absent: bool,
) -> Result<(), String> {
    if let Some(path) = workspace_override {
        if is_stale_workspace_override(path) {
            log::warn!(
                "⏰ Scheduled task '{}' ({}) references stale workspace override '{}'; \
                 clearing override and falling back to the default workspace.",
                task_name,
                task_id,
                path
            );
            WorkspaceService::cancel_override(session_id).await?;
            repo.update_scheduled_task(
                task_id,
                UpdateScheduledTaskParams {
                    workspace_override: Some(None),
                    ..Default::default()
                },
            )
            .await
            .map_err(|e| {
                format!(
                    "Failed to clear stale workspace override for scheduled task {}: {}",
                    task_id, e
                )
            })?;
            Ok(())
        } else {
            WorkspaceService::set_override(session_id, path.to_string()).await
        }
    } else if clear_when_absent {
        WorkspaceService::cancel_override(session_id).await
    } else {
        Ok(())
    }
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

/// Sync execution mode from task config to session, preserving user overrides.
///
/// Priority: unsafe > yolo > normal
/// - If task wants unsafe → always set (highest privilege)
/// - If task wants yolo → skip if session already unsafe, otherwise apply yolo
/// - If task wants normal → skip entirely, preserve whatever user set
async fn sync_execution_mode(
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

async fn execute_global_task(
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
            let task_name = format!("⏰ {}", task.name);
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

async fn execute_session_callback_with_injector<F, Fut>(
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

async fn is_session_busy(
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
fn deferral_reason(
    outcome: &crate::agent::session_manager::MessageInjectionOutcome,
) -> &'static str {
    outcome
        .deferred_reason
        .map(|reason| reason.as_str())
        .unwrap_or("unknown reason")
}

async fn inject_scheduled_message(
    manager: &AgentSessionManager,
    session_id: &str,
    task: &crate::entity::scheduled_task::Model,
) -> Result<crate::agent::session_manager::MessageInjectionOutcome, String> {
    inject_scheduled_message_with_injector(session_id, task, |session_id, message| async move {
        manager.inject_messages(session_id, vec![message]).await
    })
    .await
}

async fn inject_scheduled_message_with_injector<F, Fut>(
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

/// Why `next_run_at` is later than the next cron occurrence, and where it
/// should go instead (#3125). `None` keeps the stored value.
///
/// `next_run_at` is an absolute epoch, so a backward wall-clock change (RTC
/// mismatch, manual time change, VM restore) leaves it in the future and the
/// task stays silent until wall time catches up. The fix is the missing
/// occurrence, not the cause: no RTC/NTP detection.
fn stale_future_next_run_target(
    cron_expression: &str,
    schedule_timezone: &str,
    stored_next_run_at: i64,
    now_ms: i64,
) -> Option<i64> {
    let next = compute_next_run_for_schedule_timezone(cron_expression, now_ms, schedule_timezone)
        .ok()
        .flatten()?;
    (stored_next_run_at > next).then_some(next)
}

/// Pull every enabled recurring task's `next_run_at` back to its next cron
/// occurrence when it sits in the future (#3125).
///
/// Called at the start of every tick, including startup, before the due list is
/// read. A due task is left alone: its `next_run_at` is never later than the
/// next occurrence, so missed slots are still not replayed. Failures are
/// warn-only — the tick must run the tasks it can.
async fn reconcile_stale_future_next_runs(repo: &dyn ScheduledTaskRepository, now_ms: i64) {
    let tasks = match repo.list_enabled_recurring_tasks().await {
        Ok(tasks) => tasks,
        Err(e) => {
            log::warn!("⏰ Failed to load recurring scheduled tasks for the clock recheck: {e}");
            return;
        }
    };

    for task in tasks {
        let Some(cron_expression) = task.cron_expression.as_deref() else {
            continue;
        };
        let Some(stored_next_run_at) = task.next_run_at else {
            continue;
        };
        let Some(next_run_at) = stale_future_next_run_target(
            cron_expression,
            &task.schedule_timezone,
            stored_next_run_at,
            now_ms,
        ) else {
            continue;
        };

        match repo.snap_next_run_at_back(&task.id, next_run_at).await {
            Ok(true) => log::info!(
                "⏰ Scheduled task '{}' ({}) next run moved back to {} because the stored time was ahead of the clock",
                task.name,
                task.id,
                next_run_at
            ),
            Ok(false) => {}
            Err(e) => log::warn!(
                "⏰ Failed to move the next run back for scheduled task '{}' ({}): {}",
                task.name,
                task.id,
                e
            ),
        }
    }
}

/// Compute the next epoch-ms fire time from a cron expression using the given timezone.
/// Returns `None` if the expression is invalid or has no future occurrences.
pub fn compute_next_run_for_timezone<Tz: TimeZone>(
    cron_expression: &str,
    reference_ms: i64,
    timezone: Tz,
) -> Option<i64> {
    let normalized = super::normalize_cron(cron_expression);
    let schedule = Schedule::from_str(&normalized).ok()?;

    let after = timezone
        .timestamp_millis_opt(reference_ms + 1000)
        .single()?;

    schedule
        .after(&after)
        .next()
        .map(|dt| dt.timestamp_millis())
}

/// Compute the next fire time from a cron expression using the task's schedule timezone.
pub fn compute_next_run_for_schedule_timezone(
    cron_expression: &str,
    reference_ms: i64,
    schedule_timezone: &str,
) -> Result<Option<i64>, String> {
    let timezone = ScheduleTimezone::parse(schedule_timezone)?;
    let next_run = match timezone {
        ScheduleTimezone::Utc => {
            compute_next_run_for_timezone(cron_expression, reference_ms, chrono::Utc)
        }
        ScheduleTimezone::Local => {
            compute_next_run_for_timezone(cron_expression, reference_ms, chrono::Local)
        }
    };

    Ok(next_run)
}

/// Compute the next local-time epoch-ms fire time from a cron expression.
///
/// Scheduled tasks are user-facing calendar schedules, so daily/weekly/monthly
/// rules are interpreted in the machine's local timezone instead of UTC.
pub fn compute_next_run(cron_expression: &str, reference_ms: i64) -> Option<i64> {
    compute_next_run_for_timezone(cron_expression, reference_ms, chrono::Local)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compute_next_run_accuracy() {
        let cron = "0 * * * * * *";

        let ref_ms = 1740988800000;
        let next = compute_next_run_for_timezone(cron, ref_ms, chrono::Utc).unwrap();
        assert_eq!(next, ref_ms + 60000);

        let ref_ms = 1740988799000;
        let next = compute_next_run_for_timezone(cron, ref_ms, chrono::Utc).unwrap();
        assert_eq!(next, 1740988860000);

        let ref_ms = 1740988770000;
        let next = compute_next_run_for_timezone(cron, ref_ms, chrono::Utc).unwrap();
        assert_eq!(next, 1740988800000);
    }

    // ── Backward clock jump (#3125) ─────────────────────────────────────────

    const TEN_MINUTES_MS: i64 = 10 * 60 * 1000;

    #[test]
    fn a_stored_next_run_hours_ahead_is_pulled_back_to_the_next_occurrence() {
        // The process wrote `next_run_at` nine hours ahead, then the clock
        // moved back: `*/10` must fire at the next ten-minute slot.
        let now_ms = 1740988800000;
        let stored_next_run_at = now_ms + 9 * 60 * 60 * 1000;

        let target =
            stale_future_next_run_target("*/10 * * * *", "utc", stored_next_run_at, now_ms)
                .expect("a stale future next run must be snapped");

        assert_eq!(target, now_ms + TEN_MINUTES_MS);
        assert!(target > now_ms, "the snap must not make the task due");
    }

    #[test]
    fn a_stored_next_run_that_is_already_the_next_occurrence_is_kept() {
        let now_ms = 1740988800000;
        let stored_next_run_at = now_ms + TEN_MINUTES_MS;

        assert_eq!(
            stale_future_next_run_target("*/10 * * * *", "utc", stored_next_run_at, now_ms),
            None,
            "an up-to-date next run must not be rewritten"
        );
    }

    #[test]
    fn a_due_task_is_left_alone() {
        // Forward jump or missed slots while the app was closed: the task is
        // overdue and must still fire, so its stored time stays as it is.
        let now_ms = 1740988800000;
        let stored_next_run_at = now_ms - 3 * 60 * 60 * 1000;

        assert_eq!(
            stale_future_next_run_target("*/10 * * * *", "utc", stored_next_run_at, now_ms),
            None,
            "a due task must keep its slot until it runs"
        );
    }

    #[test]
    fn an_unparseable_cron_expression_keeps_the_stored_next_run() {
        let now_ms = 1740988800000;
        assert_eq!(
            stale_future_next_run_target("not a cron", "utc", now_ms + 9 * 60 * 60 * 1000, now_ms),
            None
        );
    }

    async fn scheduled_repo(
    ) -> crate::repositories::scheduled_task_repository::SqliteScheduledTaskRepository {
        crate::lifecycle::database::register_sqlite_vec();
        let db = sea_orm::Database::connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite should connect");
        use sea_orm_migration::MigratorTrait;
        crate::migration::Migrator::up(&db, None)
            .await
            .expect("migrations should run");
        crate::repositories::scheduled_task_repository::SqliteScheduledTaskRepository::new(db)
    }

    async fn seed_recurring_task(
        repo: &crate::repositories::scheduled_task_repository::SqliteScheduledTaskRepository,
        id: &str,
        cron_expression: &str,
        next_run_at: i64,
    ) {
        use crate::repositories::scheduled_task_repository::CreateScheduledTaskParams;
        repo.create_scheduled_task(CreateScheduledTaskParams {
            id: id.to_string(),
            name: format!("task {id}"),
            task_category: crate::scheduled::TASK_CATEGORY_GLOBAL.to_string(),
            cron_expression: Some(cron_expression.to_string()),
            schedule_timezone: "utc".to_string(),
            assistant_id: "asst-test".to_string(),
            message: "tick".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: None,
            session_id: None,
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(next_run_at),
        })
        .await
        .expect("seed task should insert");
    }

    #[tokio::test]
    async fn the_tick_snaps_a_stale_future_row_and_leaves_current_and_due_rows_alone() {
        let repo = scheduled_repo().await;
        let now_ms = 1740988800000;
        let stale_next_run_at = now_ms + 9 * 60 * 60 * 1000;

        seed_recurring_task(&repo, "stale", "*/10 * * * *", stale_next_run_at).await;
        seed_recurring_task(&repo, "current", "*/10 * * * *", now_ms + TEN_MINUTES_MS).await;
        seed_recurring_task(&repo, "due", "*/10 * * * *", now_ms - TEN_MINUTES_MS).await;

        reconcile_stale_future_next_runs(&repo, now_ms).await;

        let stale = repo
            .get_scheduled_task("stale")
            .await
            .expect("read stale task")
            .expect("stale task exists");
        assert_eq!(
            stale.next_run_at,
            Some(now_ms + TEN_MINUTES_MS),
            "the stale future row must be pulled back to the next occurrence"
        );

        let current = repo
            .get_scheduled_task("current")
            .await
            .expect("read current task")
            .expect("current task exists");
        assert_eq!(
            current.next_run_at,
            Some(now_ms + TEN_MINUTES_MS),
            "an up-to-date row must not change"
        );

        let due = repo
            .get_scheduled_task("due")
            .await
            .expect("read due task")
            .expect("due task exists");
        assert_eq!(
            due.next_run_at,
            Some(now_ms - TEN_MINUTES_MS),
            "a due row must keep its slot until it runs"
        );

        // The reconciled row is still due exactly once, at the next slot.
        let due_now = repo.list_due_tasks(now_ms).await.expect("due list");
        assert_eq!(due_now.len(), 1);
        assert_eq!(due_now[0].id, "due");
    }
}
