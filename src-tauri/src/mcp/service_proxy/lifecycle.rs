//! Construction and teardown for [`MCPServiceProxy`]: the builder entry
//! point, builtin-server initialization, reuse reconstruction (#3521), and
//! the force-stop sweep (#2633).

use super::builder::MCPServiceProxyBuilder;
use super::factory::create_builtin_server;
use super::types::SessionManagers;
use super::{ForceStopReport, MCPServiceProxy, ProxyReuseHandles};
use crate::mcp::builtin::service_id::BuiltinServiceId;
use crate::mcp::builtin::BuiltinMCPServer;
use crate::mcp::session_isolation::{HttpSessionManager, SessionMCPManager};
use crate::session::SessionManager;
use sea_orm::DatabaseConnection;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

impl MCPServiceProxy {
    /// Order- and duplicate-insensitive form of an external server ID list, so
    /// the request-boundary reconcile compares two lists as sets (#3520).
    pub(crate) fn normalize_server_ids(ids: Vec<String>) -> Vec<String> {
        let mut normalized = ids;
        normalized.sort();
        normalized.dedup();
        normalized
    }

    /// Create a new session-bound proxy using builder
    ///
    /// # Arguments
    /// * `session_id` - Unique identifier for the agent session
    /// * `external_mcp_manager` - Shared manager for external MCP servers
    /// * `db` - Shared SeaORM database connection
    /// * `session_manager` - Shared SessionManager for workspace/attachments
    /// * `http_manager` - Session-specific HTTP manager
    /// * `stdio_manager` - Session-specific Stdio manager
    ///
    /// # Returns
    /// * `MCPServiceProxyBuilder` - Builder to configure additional options
    pub fn builder(
        session_id: String,
        db: Arc<DatabaseConnection>,
        session_manager: Arc<SessionManager>,
        http_manager: Arc<HttpSessionManager>,
        stdio_manager: Arc<SessionMCPManager>,
    ) -> MCPServiceProxyBuilder {
        MCPServiceProxyBuilder::new(session_id, db, session_manager, http_manager, stdio_manager)
    }

    /// Internal method to create the proxy (used by builder)
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn create(
        session_id: String,
        tool_ids: Vec<String>,
        mcp_server_ids: Vec<String>,
        db: Arc<DatabaseConnection>,
        session_manager: Arc<SessionManager>,
        http_manager: Arc<HttpSessionManager>,
        stdio_manager: Arc<SessionMCPManager>,
        tool_timeout_seconds: u64,
        is_builtin_only: bool,
    ) -> Result<Self, String> {
        let mut builtin_servers = HashMap::new();

        for tool_id in &tool_ids {
            if let Some(server) = create_builtin_server(
                tool_id,
                session_id.clone(),
                db.clone(),
                session_manager.clone(),
            )
            .await?
            {
                let storage_key = BuiltinServiceId::from_alias(tool_id)
                    .map(|service_id| service_id.name().to_string())
                    .unwrap_or_else(|| tool_id.to_string());
                builtin_servers.insert(storage_key, Arc::from(server));
                log::debug!(
                    "Initialized builtin server '{}' for session '{}'",
                    tool_id,
                    session_id
                );
            } else {
                log::warn!(
                    "Unknown builtin tool ID '{}' requested for session '{}'",
                    tool_id,
                    session_id
                );
            }
        }

        Ok(Self {
            session_id,
            builtin_servers,
            session_stdio_tool_cache: Arc::new(RwLock::new(HashMap::new())),
            session_http_tool_cache: Arc::new(RwLock::new(HashMap::new())),
            session_managers: SessionManagers {
                http: http_manager,
                stdio: stdio_manager,
            },
            tool_timeout_seconds,
            is_builtin_only,
            configured_mcp_server_ids: Arc::new(RwLock::new(Self::normalize_server_ids(
                mcp_server_ids,
            ))),
        })
    }

    /// Reassemble a proxy from shared runtime handles and a resolved builtin
    /// map (issue #3521). [`MCPServiceProxyBuilder::build_reusing`] resolves
    /// the builtin instances: still-enabled ones are `Arc`-cloned from the
    /// existing proxy, newly enabled ones are created fresh.
    pub(crate) fn reconstructed(
        session_id: String,
        builtin_servers: HashMap<String, Arc<dyn BuiltinMCPServer>>,
        handles: ProxyReuseHandles,
        tool_timeout_seconds: u64,
        is_builtin_only: bool,
        mcp_server_ids: Vec<String>,
    ) -> Self {
        Self {
            session_id,
            builtin_servers,
            session_stdio_tool_cache: handles.stdio_tool_cache,
            session_http_tool_cache: handles.http_tool_cache,
            session_managers: SessionManagers {
                http: handles.http_manager,
                stdio: handles.stdio_manager,
            },
            tool_timeout_seconds,
            is_builtin_only,
            configured_mcp_server_ids: Arc::new(RwLock::new(Self::normalize_server_ids(
                mcp_server_ids,
            ))),
        }
    }

    /// Shared runtime handles for a builtins-only proxy recreate (issue #3521):
    /// the external session managers and both per-session tool caches exactly
    /// as stored, so a rebuilt proxy can `Arc`-share them instead of replacing
    /// them.
    pub(crate) fn reuse_handles(&self) -> ProxyReuseHandles {
        ProxyReuseHandles {
            stdio_manager: self.session_managers.stdio.clone(),
            http_manager: self.session_managers.http.clone(),
            stdio_tool_cache: self.session_stdio_tool_cache.clone(),
            http_tool_cache: self.session_http_tool_cache.clone(),
        }
    }

    /// Shared handle to one builtin server instance, for reuse and tests.
    pub(crate) fn builtin_server_arc(&self, server_id: &str) -> Option<Arc<dyn BuiltinMCPServer>> {
        self.builtin_servers.get(server_id).cloned()
    }

    /// Mark every builtin server in this proxy as force-terminated for the
    /// bound session. Must run before [`Self::kill_session_processes`] so a
    /// late tool dispatch cannot create resources after the kill sweep.
    pub fn mark_session_terminated(&self) {
        for server in self.builtin_servers.values() {
            server.mark_session_terminated();
        }
    }

    /// Cancel session-owned resources in every builtin server for this proxy.
    ///
    /// Every server is attempted even when one of them fails, so a single
    /// failing server cannot skip the rest of the sweep. Failures are returned
    /// together with the number of resources that were really killed, so
    /// callers report partial cleanup honestly (issue #2633).
    pub async fn kill_session_processes(&self) -> Result<usize, String> {
        let report = self.force_stop_session_resources().await;
        if report.failures.is_empty() {
            return Ok(report.killed);
        }

        Err(format!(
            "partial force-stop for session {} ({} resource(s) killed): {}",
            self.session_id,
            report.killed,
            report.failures.join("; ")
        ))
    }

    /// Force-stop sweep that always completes across every builtin server and
    /// reports the real killed count plus per-server failures, so callers
    /// never lose partial-cleanup counts (issue #2633 S2.1).
    pub async fn force_stop_session_resources(&self) -> ForceStopReport {
        let mut killed_count = 0;
        let mut failures: Vec<String> = Vec::new();

        for (server_id, server) in &self.builtin_servers {
            match server.kill_session_processes(&self.session_id).await {
                Ok(killed) => killed_count += killed,
                Err(error) => {
                    log::error!(
                        "Builtin server '{}' failed to force-stop resources for session {}: {}",
                        server_id,
                        self.session_id,
                        error
                    );
                    failures.push(format!("{}: {}", server_id, error));
                }
            }
        }

        ForceStopReport {
            killed: killed_count,
            failures,
        }
    }
}
