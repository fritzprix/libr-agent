use super::AgentSessionManager;
use crate::agent::state::AgentSession;
use crate::execution_mode::ExecutionMode;
use crate::repositories::SessionRepository;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Compare-and-restore helper for a failed persist after an optimistic in-memory write.
///
/// If another writer already moved `current` past `written`, keep `current`.
pub fn revert_mode_if_unchanged(
    current: ExecutionMode,
    written: ExecutionMode,
    previous: ExecutionMode,
) -> ExecutionMode {
    if current == written {
        previous
    } else {
        current
    }
}

/// Persist and apply session execution mode.
///
/// Returns the tool-call IDs that were auto-approved as a side effect of the
/// mode change (empty when switching to `normal`, when no session is active,
/// or when drain fails after the mode is already persisted).
///
/// # SSOT
/// Active sessions: `AgentSession.metadata.execution_mode` is the only in-memory
/// authority. The DB mirrors it for cold open / HTTP GET.
///
/// # Race notes
/// - In-memory update runs under the active-sessions write lock so readers never
///   observe a torn mode.
/// - Memory is updated **before** DB so tool approval / warm UI see the new mode
///   immediately.
/// - On DB failure we revert memory only if it still equals the mode we wrote
///   (compare-and-restore), so a concurrent successful `set_execution_mode` is
///   not clobbered by a late failure rollback.
/// - Auto-approval drain runs after persist. Drain errors are logged and do not
///   fail the command, so the frontend can apply the committed mode.
pub async fn set_execution_mode(
    manager: &AgentSessionManager,
    session_id: &str,
    mode: ExecutionMode,
) -> Result<Vec<String>, String> {
    set_execution_mode_in(
        &manager.active_sessions,
        &manager.session_repo,
        Some(manager.event_dispatcher()),
        session_id,
        mode,
    )
    .await
}

pub async fn set_execution_mode_in(
    active_sessions: &RwLock<HashMap<String, AgentSession>>,
    session_repo: &Arc<dyn SessionRepository>,
    dispatcher: Option<Arc<dyn crate::agent::events::AgentEventDispatcher>>,
    session_id: &str,
    mode: ExecutionMode,
) -> Result<Vec<String>, String> {
    let previous_mode = {
        let mut active = active_sessions.write().await;
        if let Some(session) = active.get_mut(session_id) {
            let previous = session.metadata.execution_mode;
            session.metadata.execution_mode = mode;
            Some(previous)
        } else {
            None
        }
    };

    if let Err(error) = session_repo.update_execution_mode(session_id, mode).await {
        if let Some(previous) = previous_mode {
            let mut active = active_sessions.write().await;
            if let Some(session) = active.get_mut(session_id) {
                session.metadata.execution_mode =
                    revert_mode_if_unchanged(session.metadata.execution_mode, mode, previous);
            }
        }
        return Err(format!(
            "Failed to update session execution mode: {}",
            error
        ));
    }

    if previous_mode.is_none() {
        log::info!(
            "Updated execution mode for persisted session '{}' to {} (no active runtime)",
            session_id,
            mode.as_str()
        );
    } else {
        log::info!(
            "Set execution mode for session '{}' to {}",
            session_id,
            mode.as_str()
        );
    }

    let mut resolved_ids = Vec::new();
    if let Some(include_hard_approvals) = mode.include_hard_approvals() {
        if previous_mode.is_some() {
            // Drain matching approvals under the pending-approvals write lock so a
            // concurrent manual approve/reject cannot interleave between snapshot
            // and resolve. Event emit stays best-effort; the frontend reconciles
            // widgets from the command's resolved IDs (with a local fallback).
            match super::approvals::approve_all_pending_tool_approvals_in(
                active_sessions,
                dispatcher,
                session_id,
                include_hard_approvals,
            )
            .await
            {
                Ok(ids) => resolved_ids = ids,
                Err(error) => {
                    log::error!(
                        "Failed to auto-approve pending tools after setting execution mode for session '{}': {}",
                        session_id,
                        error
                    );
                }
            }
        }
    }

    crate::agent::events::emit_resource_updated("session", "update", Some(session_id.to_string()));

    Ok(resolved_ids)
}

impl AgentSessionManager {
    pub async fn get_execution_mode(&self, session_id: &str) -> ExecutionMode {
        {
            let active = self.active_sessions.read().await;
            if let Some(session) = active.get(session_id) {
                return session.execution_mode();
            }
        }

        if let Ok(Some(metadata)) = self.session_repo.get_session(session_id).await {
            return metadata.execution_mode;
        }

        ExecutionMode::Normal
    }

    pub async fn set_execution_mode(
        &self,
        session_id: &str,
        mode: ExecutionMode,
    ) -> Result<Vec<String>, String> {
        set_execution_mode(self, session_id, mode).await
    }
}
