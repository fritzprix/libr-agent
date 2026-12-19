use super::super::service_proxy::MCPServiceProxy;
use super::super::session_isolation::{HttpSessionManager, SessionMCPManager};
use super::super::session_isolation_config::SessionIsolationConfig;
use super::MCPServiceProxyManager;
use crate::agent::events::AgentEventDispatcher;
use crate::agent::runtime_state::SessionRuntimeState;
use std::collections::HashMap;
use std::sync::Arc;

impl MCPServiceProxyManager {
    /// Ensure a session has a proxy that matches its persisted agent configuration.
    ///
    /// Unlike `ensure_builtin_proxy`, this path is config-aware: it resolves the session's
    /// assistant-backed `AgentConfig`, derives both builtin and external MCP requirements, and then
    /// delegates to `create_proxy()`. That means an existing builtin-only lazy proxy will
    /// be recreated when the session configuration requires stdio/HTTP MCP servers.
    pub async fn ensure_configured_proxy(
        &self,
        session_id: &str,
        dispatcher: Option<Arc<dyn AgentEventDispatcher>>,
    ) -> Result<Arc<MCPServiceProxy>, String> {
        use crate::repositories::session_repository::SessionRepository;

        let session_repo = crate::state::get_session_repository();
        let session = session_repo
            .get_session(session_id)
            .await
            .map_err(|e| format!("Failed to load session {}: {}", session_id, e))?
            .ok_or_else(|| format!("Session not found: {}", session_id))?;
        let (tool_ids, mcp_server_ids) =
            crate::agent::resolve_session_mcp_bindings(&session).await?;

        self.create_proxy(session_id.to_string(), tool_ids, mcp_server_ids, dispatcher)
            .await
    }

    /// Lazily initialise a builtin-only proxy for a session that has no active proxy.
    ///
    /// Called by [`crate::mcp::service_proxy_manager::MCPServiceProxyManager::call_tool`] when a builtin tool is requested for a session whose proxy
    /// (e.g., a session that exists in the DB but has not yet run
    /// a workflow in this app session). This prevents spurious "Session context not found"
    /// errors when UI components poll builtin tools (e.g., attachments listing) for
    /// idle sessions.
    ///
    /// Only builtins are wired up — no external stdio/HTTP servers are started.
    /// If the session's agent config cannot be loaded, falls back to
    /// `CORE_BUILTIN_SERVICE_ALIASES` (the full non-optional builtin set).
    pub async fn ensure_builtin_proxy(
        &self,
        session_id: &str,
    ) -> Result<Arc<MCPServiceProxy>, String> {
        if let Some(existing) = self.get_proxy(session_id).await {
            return Ok(existing);
        }

        // Per-session tokio Mutex intentionally held across publish + builtin_ready.
        // Same single-flight lock as create_proxy / destroy_proxy; not a worker-thread hazard.
        let session_guard = self.session_creation_guard(session_id).await;
        let _session_lock = session_guard.lock().await;

        if let Some(existing) = self.get_proxy(session_id).await {
            return Ok(existing);
        }

        // Test-only hold: deterministic tests park creation here (inside the
        // creation guard, after the double-check) to race terminate against an
        // in-flight lazy creation (issue #2633 G2.1).
        #[cfg(test)]
        {
            let hold = self.lazy_creation_holds.lock().await.remove(session_id);
            if let Some((ready_tx, release_rx)) = hold {
                let _ = ready_tx.send(());
                let _ = release_rx.await;
            }
        }

        log::debug!(
            "Lazily initialising builtin-only proxy for idle session: {}",
            session_id
        );

        let tool_ids = self.resolve_tool_ids_for_session(session_id).await;
        let workspace_dir =
            crate::session::resolve_session_workspace_dir(&self.session_manager, session_id)
                .await?;
        let (channel_event_tx, channel_event_rx) =
            crate::mcp::session_isolation::channel_events::create_channel_event_bus();
        crate::mcp::session_isolation::channel_dispatch::spawn_session_channel_dispatch_task(
            session_id.to_string(),
            channel_event_rx,
        );
        let empty_stdio = SessionMCPManager::new(
            session_id.to_string(),
            HashMap::new(),
            SessionIsolationConfig::default(),
            workspace_dir,
            channel_event_tx,
        );
        let empty_http = HttpSessionManager::new(session_id.to_string(), HashMap::new());

        let proxy = MCPServiceProxy::builder(
            session_id.to_string(),
            self.db.clone(),
            self.session_manager.clone(),
            Arc::new(empty_http.clone()),
            Arc::new(empty_stdio.clone()),
        )
        .with_tool_ids(tool_ids.clone())
        // A builtin-only proxy is configured for no external server at all, so
        // the reconcile must see an empty ID list here (#3520).
        .with_mcp_server_ids(Vec::new())
        .with_builtin_only(true)
        .build()
        .await?;

        let proxy_arc = Arc::new(proxy);
        self.proxies
            .write()
            .await
            .insert(session_id.to_string(), proxy_arc.clone());
        self.session_stdio_managers
            .write()
            .await
            .insert(session_id.to_string(), empty_stdio);
        self.session_http_managers
            .write()
            .await
            .insert(session_id.to_string(), empty_http);
        self.set_runtime_state(session_id, SessionRuntimeState::builtin_ready(), None)
            .await;

        drop(_session_lock);

        log::info!(
            "Lazily initialised builtin-only proxy for idle session {} with tools: {:?}",
            session_id,
            tool_ids
        );

        Ok(proxy_arc)
    }

    /// Resolve the builtin tool IDs for a session via `resolve_agent_config`.
    ///
    /// Falls back to [`CORE_BUILTIN_SERVICE_ALIASES`] if the session or assistant row cannot
    /// be loaded.
    async fn resolve_tool_ids_for_session(&self, session_id: &str) -> Vec<String> {
        use crate::agent::tools::extract_builtin_tool_ids;
        use crate::mcp::builtin::service_id::CORE_BUILTIN_SERVICE_ALIASES;
        use crate::repositories::session_repository::SessionRepository;

        let repo = crate::state::get_session_repository();
        match repo.get_session(session_id).await {
            Ok(Some(session)) => {
                if let Ok(agent_config) = crate::agent::resolve_agent_config(&session).await {
                    return extract_builtin_tool_ids(&agent_config);
                }
            }
            Ok(None) => {
                log::warn!(
                    "Session {} not found in DB during lazy proxy init; using core builtins",
                    session_id
                );
            }
            Err(error) => {
                log::warn!(
                    "DB error loading session {} for lazy proxy init: {}; using core builtins",
                    session_id,
                    error
                );
            }
        }

        CORE_BUILTIN_SERVICE_ALIASES
            .iter()
            .map(|service_id| service_id.to_string())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repositories::session_repository::{
        SessionMetadata, SessionRepository, SessionToolOverride,
    };

    /// #3518: the lazy builtin proxy resolves tool ids through
    /// `resolve_agent_config`, so it must see the persisted session override.
    #[tokio::test]
    async fn lazy_tool_ids_reflect_the_session_tool_override() {
        use crate::repositories::assistant_repository::AssistantRepository;
        use sea_orm_migration::MigratorTrait;

        let _guard = crate::state::lock_test_global_state().await;
        crate::lifecycle::database::register_sqlite_vec();
        let db = sea_orm::Database::connect("sqlite::memory:")
            .await
            .expect("memory db");
        crate::migration::Migrator::up(&db, None)
            .await
            .expect("migrations");
        crate::state::set_session_repository(
            crate::repositories::session_repository::SqliteSessionRepository::new(db.clone()),
        );
        crate::state::set_assistant_repository(
            crate::repositories::assistant_repository::SqliteAssistantRepository::new(db.clone()),
        );
        crate::state::get_assistant_repository()
            .create_assistant(
                "assistant-lazy".to_string(),
                "Lazy".to_string(),
                serde_json::json!({
                    "systemPrompt": "base",
                    "allowedBuiltInServiceAliases": ["planning"]
                })
                .to_string(),
            )
            .await
            .expect("assistant row");

        let mut session = SessionMetadata::test_fixture("lazy-override");
        session.assistant_id = Some("assistant-lazy".to_string());
        session.tool_config_override = Some(SessionToolOverride {
            builtin_services: Some(vec!["browser".to_string()]),
            mcp_server_ids: None,
        });
        crate::state::get_session_repository()
            .upsert_session(&session)
            .await
            .expect("session row");

        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let session_manager = Arc::new(
            crate::session::SessionManager::new_with_base_dir(temp_dir.path().join("session-root"))
                .expect("session manager"),
        );
        let manager = MCPServiceProxyManager::new(Arc::new(db), session_manager);

        let tool_ids = manager.resolve_tool_ids_for_session("lazy-override").await;

        assert!(tool_ids.contains(&"browser".to_string()), "{tool_ids:?}");
        assert!(
            !tool_ids.contains(&"planning".to_string()),
            "an optional service outside the override is dropped: {tool_ids:?}"
        );
        for core in crate::mcp::builtin::service_id::CORE_BUILTIN_SERVICE_ALIASES {
            assert!(
                tool_ids.contains(&core.to_string()),
                "core service '{core}' must survive the override: {tool_ids:?}"
            );
        }
    }
}
