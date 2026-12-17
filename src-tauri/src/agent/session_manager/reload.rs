use super::AgentSessionManager;

/// The facts [`validate_session_reloadable`] needs about one session, read
/// once so every command that mutates a session's live tool configuration
/// (reload, reset override) rejects the same states.
pub(crate) struct SessionGuardState {
    pub status: crate::repositories::SessionStatus,
    pub is_transitioning: bool,
    pub is_compacting: bool,
}

/// Read the guard state for `session_id` from the active map, falling back to
/// the stored row for a session this process is not running.
pub(crate) async fn session_guard_state(
    manager: &AgentSessionManager,
    session_id: &str,
) -> Result<SessionGuardState, String> {
    use crate::repositories::SessionStatus;

    let active = manager.active_sessions.read().await;
    if let Some(session) = active.get(session_id) {
        let trans = session.status_transition.read().await;
        let is_transitioning = matches!(
            trans.as_ref(),
            Some(crate::agent::state::SessionStatusTransition::ToStatus(
                SessionStatus::Busy | SessionStatus::Queued
            ))
        );
        let is_compacting = session.compaction.snapshot().await.is_in_flight();
        return Ok(SessionGuardState {
            status: session.metadata.status.clone(),
            is_transitioning,
            is_compacting,
        });
    }
    drop(active);

    let meta = manager
        .session_repo
        .get_session(session_id)
        .await
        .map_err(|e| format!("Failed to load session {}: {}", session_id, e))?
        .ok_or_else(|| format!("Session not found: {}", session_id))?;
    Ok(SessionGuardState {
        status: meta.status,
        is_transitioning: false,
        is_compacting: false,
    })
}

/// Reload session tools, skills, and instructions context without wiping conversation history.
///
/// Recreates the session MCP proxy to refresh tool schemas and assistant bindings,
/// invalidates the in-memory prompt cache, and emits a session update event for frontend
/// skills and tools revalidation.
pub(crate) async fn reload_session(
    manager: &AgentSessionManager,
    session_id: &str,
) -> Result<(), String> {
    // 1. Status guard: reject busy, queued, provisioning, or in-flight transitions/compaction
    let guard = session_guard_state(manager, session_id).await?;
    validate_session_reloadable(&guard.status, guard.is_transitioning, guard.is_compacting)?;

    // 2. Invalidate active session stable prompt cache so the next LLM turn rebuilds it
    {
        let active = manager.active_sessions.read().await;
        if let Some(session) = active.get(session_id) {
            *session.cached_stable_prompt.write().await = None;
        }
    }

    // 3. Force MCP proxy recreate to pick up changed bindings or tool schemas.
    manager.proxy_manager.destroy_proxy(session_id).await;
    manager
        .proxy_manager
        .ensure_configured_proxy(session_id, Some(manager.event_dispatcher()))
        .await?;

    // 4. Invalidate skills scan cache so disk changes are picked up on revalidation
    crate::services::skill_service::invalidate_skill_scan_cache();

    // 5. Emit session resource update to trigger skills / tool discovery revalidation on frontend
    crate::agent::events::emit_resource_updated("session", "update", Some(session_id.to_string()));

    Ok(())
}

pub(crate) fn validate_session_reloadable(
    status: &crate::repositories::SessionStatus,
    is_transitioning: bool,
    is_compacting: bool,
) -> Result<(), String> {
    use crate::repositories::SessionStatus;

    if is_transitioning || is_compacting {
        return Err(
            "Cannot reload session while an execution or compaction is in progress.".to_string(),
        );
    }

    match status {
        SessionStatus::Busy | SessionStatus::Queued | SessionStatus::Provisioning => Err(format!(
            "Cannot reload session while it is {}.",
            status.as_str()
        )),
        SessionStatus::Idle | SessionStatus::Paused | SessionStatus::Error => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::validate_session_reloadable;
    use crate::repositories::SessionStatus;

    #[test]
    fn test_validate_session_reloadable_status_guards() {
        assert!(validate_session_reloadable(&SessionStatus::Idle, false, false).is_ok());
        assert!(validate_session_reloadable(&SessionStatus::Paused, false, false).is_ok());
        assert!(validate_session_reloadable(&SessionStatus::Error, false, false).is_ok());

        assert!(validate_session_reloadable(&SessionStatus::Busy, false, false).is_err());
        assert!(validate_session_reloadable(&SessionStatus::Queued, false, false).is_err());
        assert!(validate_session_reloadable(&SessionStatus::Provisioning, false, false).is_err());

        assert!(validate_session_reloadable(&SessionStatus::Idle, true, false).is_err());
        assert!(validate_session_reloadable(&SessionStatus::Idle, false, true).is_err());
    }

    /// #3522 acceptance: the user-facing Reset command is rejected in exactly
    /// the states `reload_session` rejects — it rebuilds the same proxy.
    mod tool_override_reset_guard {
        use crate::agent::events::AgentEventDispatcher;
        use crate::agent::lifecycle::creation::test_support::{
            init_isolated_test_env, RecordingEventDispatcher,
        };
        use crate::agent::repositories::AgentRepositories;
        use crate::agent::session_manager::AgentSessionManager;
        use crate::agent::state::{build_test_session, SessionStatusTransition};
        use crate::repositories::assistant_repository::AssistantRepository;
        use crate::repositories::{
            SessionMetadata, SessionRepository, SessionStatus, SessionToolOverride,
            SqliteSessionRepository,
        };
        use std::collections::HashMap;
        use std::sync::Arc;

        /// Build a manager whose active map holds one busy/idle session with a
        /// stored override, so an accepted reset is visible on the session row.
        async fn manager_with_status(
            session_id: &str,
            status: SessionStatus,
            transitioning_to: Option<SessionStatus>,
        ) -> (AgentSessionManager, Arc<dyn SessionRepository>) {
            let env = init_isolated_test_env().await;
            let db = env.db.as_ref().clone();
            let session_repo: Arc<dyn SessionRepository> =
                Arc::new(SqliteSessionRepository::new(db.clone()));
            crate::state::set_session_repository(SqliteSessionRepository::new(db.clone()));
            crate::state::set_mcp_service_proxy_manager(Arc::clone(&env.proxy_manager));

            let mut active = build_test_session(session_id);
            active.metadata.status = status;
            // The reset rebuilds the MCP proxy, which needs an assistant row to
            // resolve the restored default toolset from.
            crate::state::get_assistant_repository()
                .create_assistant(
                    "assistant-reset-override".to_string(),
                    "Reset override".to_string(),
                    serde_json::json!({
                        "systemPrompt": "base",
                        "allowedBuiltInServiceAliases": ["planning"]
                    })
                    .to_string(),
                )
                .await
                .expect("assistant row");
            active.metadata.assistant_id = Some("assistant-reset-override".to_string());
            active.metadata.tool_config_override = Some(SessionToolOverride {
                builtin_services: Some(vec!["browser".to_string()]),
                mcp_server_ids: None,
            });
            if let Some(next) = transitioning_to {
                *active.status_transition.write().await =
                    Some(SessionStatusTransition::ToStatus(next));
            }
            let metadata: SessionMetadata = active.metadata.clone();

            let mut active_map = HashMap::new();
            active_map.insert(session_id.to_string(), active);

            session_repo
                .upsert_session(&metadata)
                .await
                .expect("session row");

            let manager = AgentSessionManager::new_with_repositories(
                Arc::new(RecordingEventDispatcher::default()) as Arc<dyn AgentEventDispatcher>,
                Arc::clone(&env.proxy_manager),
                AgentRepositories::new(Arc::clone(&session_repo)),
                Arc::new(tokio::sync::RwLock::new(active_map)),
            );
            (manager, session_repo)
        }

        async fn stored_override(
            repo: &Arc<dyn SessionRepository>,
            session_id: &str,
        ) -> Option<SessionToolOverride> {
            repo.get_session(session_id)
                .await
                .expect("read session")
                .and_then(|session| session.tool_config_override)
        }

        #[tokio::test]
        async fn reset_is_rejected_while_busy_queued_or_provisioning() {
            let _lock = crate::state::lock_test_global_state().await;
            for status in [
                SessionStatus::Busy,
                SessionStatus::Queued,
                SessionStatus::Provisioning,
            ] {
                let session_id = "reset-override-blocked-status";
                let (manager, repo) = manager_with_status(session_id, status.clone(), None).await;

                let error = manager
                    .reset_session_tool_override(session_id)
                    .await
                    .expect_err("a busy session must refuse the reset");
                assert!(
                    error.contains("Cannot reload session while it is"),
                    "unexpected error for {status:?}: {error}"
                );
                assert!(
                    stored_override(&repo, session_id).await.is_some(),
                    "a rejected reset must leave the override in place"
                );
            }
        }

        #[tokio::test]
        async fn reset_is_rejected_while_transitioning() {
            let _lock = crate::state::lock_test_global_state().await;
            let session_id = "reset-override-transitioning";
            let (manager, repo) =
                manager_with_status(session_id, SessionStatus::Idle, Some(SessionStatus::Busy))
                    .await;

            assert!(manager
                .reset_session_tool_override(session_id)
                .await
                .is_err());
            assert!(
                stored_override(&repo, session_id).await.is_some(),
                "a transitioning session must keep its override"
            );
        }

        #[tokio::test]
        async fn reset_is_rejected_while_compacting() {
            let _lock = crate::state::lock_test_global_state().await;
            let session_id = "reset-override-compacting";
            let (manager, repo) = manager_with_status(session_id, SessionStatus::Idle, None).await;
            // An idle session with compaction in flight is still blocked, so the
            // status guard alone cannot explain the rejection.
            {
                let active = manager.active_sessions.read().await;
                let session = active.get(session_id).expect("active session");
                session
                    .compaction
                    .try_begin(
                        crate::agent::state::CompactionKind::Manual,
                        Some("tail-1".to_string()),
                        1_000,
                    )
                    .await;
            }

            let error = manager
                .reset_session_tool_override(session_id)
                .await
                .expect_err("a compacting session must refuse the reset");
            assert!(
                error.contains("compaction is in progress"),
                "unexpected error: {error}"
            );
            assert!(
                stored_override(&repo, session_id).await.is_some(),
                "a rejected reset must leave the override in place"
            );
        }

        #[tokio::test]
        async fn reset_clears_the_override_on_an_idle_session() {
            let _lock = crate::state::lock_test_global_state().await;
            let session_id = "reset-override-idle";
            let (manager, repo) = manager_with_status(session_id, SessionStatus::Idle, None).await;
            assert!(
                stored_override(&repo, session_id).await.is_some(),
                "fixture starts with an override"
            );

            manager
                .reset_session_tool_override(session_id)
                .await
                .expect("idle sessions accept the reset");
            assert!(
                stored_override(&repo, session_id).await.is_none(),
                "the reset must clear the stored override"
            );
        }
    }
}

impl AgentSessionManager {
    /// Reload session tools, skills, and instructions context without wiping conversation history.
    ///
    /// Recreates the session MCP proxy to refresh tool schemas and assistant bindings,
    /// invalidates the in-memory prompt cache, and emits a session update event for frontend
    /// skills and tools revalidation.
    pub async fn reload_session(&self, session_id: &str) -> Result<(), String> {
        reload_session(self, session_id).await
    }
}
