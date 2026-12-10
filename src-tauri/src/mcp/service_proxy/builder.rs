use super::MCPServiceProxy;
use crate::mcp::session_isolation::{HttpSessionManager, SessionMCPManager};
use crate::session::SessionManager;
use sea_orm::DatabaseConnection;
use std::sync::Arc;

/// Builder for MCPServiceProxy
pub struct MCPServiceProxyBuilder {
    session_id: String,
    tool_ids: Vec<String>,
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
            self.db,
            self.session_manager,
            self.http_manager,
            self.stdio_manager,
            timeout,
            self.is_builtin_only,
        )
        .await
    }

    /// Helper to fetch tool timeout from system settings in DB
    async fn fetch_tool_timeout() -> u64 {
        crate::models::system_settings::SystemSettings::load_global()
            .await
            .mcp_tool_timeout_seconds
    }
}
