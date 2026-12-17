use super::factory::create_builtin_server;
use super::MCPServiceProxy;
use crate::mcp::builtin::service_id::BuiltinServiceId;
use crate::mcp::builtin::BuiltinMCPServer;
use crate::mcp::session_isolation::{HttpSessionManager, SessionMCPManager};
use crate::session::SessionManager;
use sea_orm::DatabaseConnection;
use std::collections::HashMap;
use std::sync::Arc;

/// Builder for MCPServiceProxy
pub struct MCPServiceProxyBuilder {
    session_id: String,
    tool_ids: Vec<String>,
    mcp_server_ids: Vec<String>,
    // external_mcp_manager: Arc<MCPServerManager>, // Removed as we use session isolation
    db: Arc<DatabaseConnection>,
    session_manager: Arc<SessionManager>,
    http_manager: Arc<HttpSessionManager>,
    stdio_manager: Arc<SessionMCPManager>,
    is_builtin_only: bool,
}

impl MCPServiceProxyBuilder {
    /// Create a new builder with required fields
    pub fn new(
        session_id: String,
        db: Arc<DatabaseConnection>,
        session_manager: Arc<SessionManager>,
        http_manager: Arc<HttpSessionManager>,
        stdio_manager: Arc<SessionMCPManager>,
    ) -> Self {
        Self {
            session_id,
            tool_ids: Vec::new(),
            mcp_server_ids: Vec::new(),
            db,
            session_manager,
            http_manager,
            stdio_manager,
            is_builtin_only: false,
        }
    }

    /// Set the tool IDs to initialize
    pub fn with_tool_ids(mut self, tool_ids: Vec<String>) -> Self {
        self.tool_ids = tool_ids;
        self
    }

    /// Set the external MCP server IDs this proxy is configured for (#3520)
    pub fn with_mcp_server_ids(mut self, mcp_server_ids: Vec<String>) -> Self {
        self.mcp_server_ids = mcp_server_ids;
        self
    }

    /// Set whether this proxy is built-in only
    pub fn with_builtin_only(mut self, is_builtin_only: bool) -> Self {
        self.is_builtin_only = is_builtin_only;
        self
    }

    /// Build the MCPServiceProxy
    pub async fn build(self) -> Result<MCPServiceProxy, String> {
        // Fetch system settings to get timeout configuration
        let timeout = Self::fetch_tool_timeout().await;

        MCPServiceProxy::create(
            self.session_id,
            self.tool_ids,
            self.mcp_server_ids,
            self.db,
            self.session_manager,
            self.http_manager,
            self.stdio_manager,
            timeout,
            self.is_builtin_only,
        )
        .await
    }

    /// Build a replacement proxy that reuses `existing`'s external runtime and
    /// still-enabled builtin instances instead of tearing the session down
    /// (issue #3521). The external session managers and both per-session tool
    /// caches are `Arc`-shared with `existing`; builtin servers for tool ids
    /// that are still enabled are reused by `Arc`, and only newly enabled
    /// builtins are created fresh.
    ///
    /// # Errors
    /// Propagates [`create_builtin_server`] failures for newly enabled builtins.
    pub(crate) async fn build_reusing(
        self,
        existing: &MCPServiceProxy,
    ) -> Result<MCPServiceProxy, String> {
        let timeout = Self::fetch_tool_timeout().await;
        let handles = existing.reuse_handles();
        let mut builtin_servers: HashMap<String, Arc<dyn BuiltinMCPServer>> = HashMap::new();

        for tool_id in &self.tool_ids {
            let storage_key = BuiltinServiceId::from_alias(tool_id)
                .map(|service_id| service_id.name().to_string())
                .unwrap_or_else(|| tool_id.clone());
            if let Some(shared) = existing.builtin_server_arc(&storage_key) {
                builtin_servers.insert(storage_key, shared);
                continue;
            }
            if let Some(server) = create_builtin_server(
                tool_id,
                self.session_id.clone(),
                self.db.clone(),
                self.session_manager.clone(),
            )
            .await?
            {
                builtin_servers.insert(storage_key, Arc::from(server));
                log::debug!(
                    "Initialized new builtin server '{}' for session '{}' during builtins-only reuse",
                    tool_id,
                    self.session_id
                );
            } else {
                log::warn!(
                    "Unknown builtin tool ID '{}' requested for session '{}'",
                    tool_id,
                    self.session_id
                );
            }
        }

        Ok(MCPServiceProxy::reconstructed(
            self.session_id,
            builtin_servers,
            handles,
            timeout,
            self.is_builtin_only,
            self.mcp_server_ids,
        ))
    }

    /// Helper to fetch tool timeout from system settings in DB.
    /// Shared with the builtins-only reuse path so both rebuild paths read the
    /// same timeout source (issue #3521).
    pub(crate) async fn fetch_tool_timeout() -> u64 {
        crate::models::system_settings::SystemSettings::load_global()
            .await
            .mcp_tool_timeout_seconds
    }
}
