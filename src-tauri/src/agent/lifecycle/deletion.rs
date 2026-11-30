use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::AgentSession;
use crate::agent::tauri_events::TauriEventDispatcher;
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::session_repository::SessionRepository;
use std::collections::HashMap;
use std::sync::Arc;
use tauri::AppHandle;
use tokio::sync::RwLock;

/// Delete an agent session and all its data
///
/// **Cascade Philosophy:** "When a parent is deleted, its children are also deleted"
/// - DB-level CASCADE automatically deletes child session records
/// - We must manually delete workspace directories for all descendants before DB deletion
pub async fn delete_session(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    app_handle: &AppHandle,
    session_id: String,
) -> Result<Vec<String>, String> {
    let dispatcher = TauriEventDispatcher::new(app_handle);
    delete_session_with_dispatcher(
        session_repo,
        active_sessions,
        proxy_manager,
        &dispatcher,
        session_id,
    )
    .await
}

/// Like [`delete_session`], with events sent through `dispatcher`.
pub async fn delete_session_with_dispatcher(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: String,
) -> Result<Vec<String>, String> {
    // 0. Collect all descendant IDs BEFORE cascade delete (so we can clean their workspaces)
    log::debug!(
        "Collecting descendants for cascade workspace cleanup: {}",
        session_id
    );
    let descendant_ids =
        crate::services::SessionCleanupService::collect_descendant_ids(&session_id).await?;

    if !descendant_ids.is_empty() {
        log::info!(
            "🌲 Cascade delete: {} will remove {} descendant session(s)",
            session_id,
            descendant_ids.len()
        );
    }

    // 1. Terminate workflow if running (for this session and all descendants)
    let _ = crate::agent::workflow::terminate_session_with_dispatcher(
        session_repo,
        active_sessions,
        proxy_manager,
        dispatcher,
        session_id.clone(),
    )
    .await;

    for descendant_id in &descendant_ids {
        let _ = crate::agent::workflow::terminate_session_with_dispatcher(
            session_repo,
            active_sessions,
            proxy_manager,
            dispatcher,
            descendant_id.clone(),
        )
        .await;
    }

    // 2. Remove from active sessions (parent + any loaded descendants)
    {
        let mut sessions = active_sessions.write().await;
        sessions.remove(&session_id);
        for descendant_id in &descendant_ids {
            sessions.remove(descendant_id);
        }
    }

    // 3. Delete workspaces and DB cascade
    crate::services::SessionCleanupService::delete_session_data_cascade(
        &session_id,
        &descendant_ids,
    )
    .await?;

    log::info!(
        "✅ Deleted agent session: {} (cascade removed {} descendants)",
        session_id,
        descendant_ids.len()
    );

    // SessionEnd hook stub (#2812): dispatch so the stub path is exercised,
    // but no command runs in v1. Also drop the in-memory hook-context slots.
    for id in std::iter::once(&session_id).chain(&descendant_ids) {
        notify_session_end_stub(id).await;
        crate::services::hooks::clear_hook_context(id);
        crate::services::hooks::lifecycle::clear_instruction_state(id);
        // #2926 gatekeeper G1.3: a deleted session must not keep its
        // `CLAUDE_ENV_FILE` variables in memory either.
        crate::services::hooks::plugin_env::clear_session_plugin_env(id);
    }

    let mut deleted_ids = vec![session_id.clone()];
    deleted_ids.extend(descendant_ids);

    // 4. Leave the session execution ids in place (#3131). A dispatch already
    // in flight when delete started cannot be stopped by the deleted rows
    // alone, but terminate_session_resources already bumped the execution id,
    // so that stale dispatch is rejected before it can lazily recreate builtin
    // instances for a session that no longer exists. The entries are tiny and
    // bounded by the number of sessions in a local app.

    crate::agent::tauri_events::emit_resource_updated("session", "delete", Some(session_id));

    Ok(deleted_ids)
}

/// Delete only this session, leaving children as orphaned top-level sessions.
///
/// - Direct children have their `parent_session_id` set to NULL (become top-level)
/// - Only this session's workspace and search index are removed
/// - No cascade to descendants
pub async fn delete_session_only(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    app_handle: &AppHandle,
    session_id: String,
) -> Result<(String, Vec<String>), String> {
    let dispatcher = TauriEventDispatcher::new(app_handle);
    delete_session_only_with_dispatcher(
        session_repo,
        active_sessions,
        proxy_manager,
        &dispatcher,
        session_id,
    )
    .await
}

/// Like [`delete_session_only`], with events sent through `dispatcher`.
pub async fn delete_session_only_with_dispatcher(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: String,
) -> Result<(String, Vec<String>), String> {
    // 1. Terminate workflow if running (this session only)
    let _ = crate::agent::workflow::terminate_session_with_dispatcher(
        session_repo,
        active_sessions,
        proxy_manager,
        dispatcher,
        session_id.clone(),
    )
    .await;

    // 2. Remove from active sessions map
    active_sessions.write().await.remove(&session_id);

    // 3. Delete workspace and db
    let orphaned_ids =
        crate::services::SessionCleanupService::delete_session_data_only(&session_id).await?;

    // Leave the session execution id in place (#3131). Workflow dispatches
    // carry the execution id their run started with, so a dispatch from the
    // pre-terminate execution is rejected at dispatch even when it enters
    // only after the rows are gone — it can never lazily recreate builtin
    // instances for a deleted session. The entries are tiny and bounded by
    // the number of sessions in a local app.

    log::info!(
        "✅ Deleted session only (children orphaned): {}",
        session_id
    );

    // SessionEnd hook stub (#2812), same rationale as the cascade path.
    notify_session_end_stub(&session_id).await;
    crate::services::hooks::clear_hook_context(&session_id);
    crate::services::hooks::lifecycle::clear_instruction_state(&session_id);
    // #2926 gatekeeper G1.3: drop the deleted session's in-memory
    // `CLAUDE_ENV_FILE` variables too.
    crate::services::hooks::plugin_env::clear_session_plugin_env(&session_id);

    crate::agent::tauri_events::emit_resource_updated(
        "session",
        "delete",
        Some(session_id.clone()),
    );

    Ok((session_id, orphaned_ids))
}

/// Dispatch the `SessionEnd` plugin hook for a deleted session (#2812, #3005).
///
/// The reason is `other`, the Claude Code value for an exit it does not name:
/// Claude Code has no per-session delete, and "clear all sessions" / "reset all
/// data" end sessions through this same deletion path.
async fn notify_session_end_stub(session_id: &str) {
    let mut params = crate::services::hooks::HookEnvelopeParams::new(
        session_id,
        std::path::PathBuf::from("."),
        crate::services::hooks::HookEvent::SessionEnd,
    );
    params.session_end_reason = Some(crate::services::hooks::SessionEndReason::Other);
    let _ = crate::services::hooks::dispatch_hook_event(
        crate::services::hooks::HookEvent::SessionEnd,
        crate::services::hooks::SessionEndReason::Other.as_str(),
        &params,
        session_id,
    )
    .await;
}
