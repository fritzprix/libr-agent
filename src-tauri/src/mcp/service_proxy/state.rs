//! State accessors for [`MCPServiceProxy`]: session binding, builtin-only
//! flag, configured external server names/IDs (#3520), and the session
//! manager handles.

use crate::mcp::session_isolation::{HttpSessionManager, SessionMCPManager};
use std::sync::Arc;

impl super::MCPServiceProxy {
    /// Get the session ID this proxy is bound to
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Returns true if this proxy was lazily initialized for built-in tools only.
    pub fn is_builtin_only(&self) -> bool {
        self.is_builtin_only
    }

    /// Returns the configured external server names for this proxy, regardless of
    /// whether those servers have already finished connecting or spawning.
    pub async fn configured_external_server_names(&self) -> Vec<String> {
        let mut names = self.session_managers.stdio.list_servers();
        names.extend(self.session_managers.http.list_servers().await);
        names.sort();
        names.dedup();
        names
    }

    /// The external MCP server **IDs** this proxy was configured with, sorted (#3520).
    ///
    /// The ID-level counterpart of [`Self::configured_external_server_names`]:
    /// a server whose config failed to load never gets a live name, so names
    /// cannot tell "the session dropped this ID" from "this ID never loaded".
    /// The request-boundary reconcile compares IDs for that reason.
    pub async fn configured_mcp_server_ids(&self) -> Vec<String> {
        self.configured_mcp_server_ids.read().await.clone()
    }

    /// Record the IDs the proxy is now configured for (#3520).
    ///
    /// Called on creation and on the `Reuse` path of `create_proxy`, where the
    /// live servers stay but the session's requested IDs changed — without
    /// this the reconcile would see the same mismatch on every turn forever.
    pub async fn set_configured_mcp_server_ids(&self, ids: Vec<String>) {
        *self.configured_mcp_server_ids.write().await = Self::normalize_server_ids(ids);
    }

    /// Get session-specific HTTP manager
    pub fn get_http_manager(&self) -> &Arc<HttpSessionManager> {
        &self.session_managers.http
    }

    /// Get session-specific Stdio manager
    pub fn get_stdio_manager(&self) -> &Arc<SessionMCPManager> {
        &self.session_managers.stdio
    }
}
