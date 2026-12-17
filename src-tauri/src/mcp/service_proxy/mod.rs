use sea_orm::DatabaseConnection;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

use super::builtin::BuiltinMCPServer;
use super::error_normalization::{external_tool_error_result, ExternalMcpErrorCategory};
use super::session_isolation::{HttpSessionManager, SessionMCPManager};
use super::types::{ContextVolatility, MCPResponse, MCPTool, ServiceContext};
use crate::mcp::builtin::service_id::BuiltinServiceId;
use crate::session::SessionManager;

pub mod builder;
pub mod factory;
pub mod routing;
pub mod types;

#[cfg(test)]
mod determinism_tests;

pub use builder::MCPServiceProxyBuilder;
use factory::create_builtin_server;
use routing::{route_tool, ToolRouting};
pub use types::{ProxyConfig, SessionManagers, SharedManagers};

/// Outcome of a force-stop sweep across every builtin server of one proxy.
///
/// The sweep always attempts every server; `killed` is the real total of
/// resources killed and `failures` carries one entry per failing server, so
/// partial cleanup is reported honestly instead of collapsing to zero
/// (issue #2633 S2.1).
#[derive(Debug, Default)]
pub struct ForceStopReport {
    /// Total resources really killed across all servers.
    pub killed: usize,
    /// Per-server failure descriptions (`server_id: error`).
    pub failures: Vec<String>,
}

/// Session-specific MCP service proxy
///
/// Each proxy instance is bound to a single agent session and holds dedicated
/// instances of builtin MCP servers. This ensures complete isolation of tool
/// state and context across concurrent sessions.
#[derive(Debug)]
pub struct MCPServiceProxy {
    /// The session this proxy is bound to
    session_id: String,

    /// Session-specific builtin server instances
    /// Key: tool_id (e.g., "knowledge", "planning")
    /// Value: shared handle to a builtin server instance. Arc-sharing lets a
    /// builtins-only proxy recreate keep the live instances (and their
    /// in-memory state) of the still-enabled builtins (issue #3521).
    builtin_servers: HashMap<String, Arc<dyn BuiltinMCPServer>>,

    /// Cached tools from session-isolated stdio servers
    /// Key: server_name, Value: list of tools
    /// This cache is populated during session creation (eager tool discovery)
    session_stdio_tool_cache: Arc<RwLock<HashMap<String, Vec<MCPTool>>>>,

    /// Cached tools from session-isolated HTTP servers
    /// Key: server_name, Value: list of tools
    session_http_tool_cache: Arc<RwLock<HashMap<String, Vec<MCPTool>>>>,

    /// Session-specific managers
    session_managers: SessionManagers,

    /// Tool execution timeout in seconds
    tool_timeout_seconds: u64,

    /// Indicates whether this proxy was created lazily for built-in tools only.
    is_builtin_only: bool,

    /// External MCP server IDs this proxy was configured with (#3520).
    ///
    /// Sorted and interior-mutable: the `Reuse` path of `create_proxy` keeps an
    /// existing proxy while the session's requested IDs change — a dropped
    /// server ID whose config failed to load leaves the live server *names*
    /// identical, so names can never converge. The request-boundary reconcile
    /// compares against this list instead.
    configured_mcp_server_ids: Arc<RwLock<Vec<String>>>,
}

/// Runtime handles shared between the old and the new proxy during a
/// builtins-only proxy recreate (issue #3521): the external session managers
/// and the per-session tool caches stay `Arc`-identical across the swap.
pub(crate) struct ProxyReuseHandles {
    pub(crate) stdio_manager: Arc<SessionMCPManager>,
    pub(crate) http_manager: Arc<HttpSessionManager>,
    pub(crate) stdio_tool_cache: Arc<RwLock<HashMap<String, Vec<MCPTool>>>>,
    pub(crate) http_tool_cache: Arc<RwLock<HashMap<String, Vec<MCPTool>>>>,
}

impl MCPServiceProxy {
    /// Order- and duplicate-insensitive form of an external server ID list, so
    /// the request-boundary reconcile compares two lists as sets (#3520).
    fn normalize_server_ids(ids: Vec<String>) -> Vec<String> {
        let mut normalized = ids;
        normalized.sort();
        normalized.dedup();
        normalized
    }

    fn tool_call_response(result: super::types::MCPResult) -> MCPResponse {
        MCPResponse {
            jsonrpc: "2.0".to_string(),
            id: Some(super::types::JsonRpcId::String(
                uuid::Uuid::new_v4().to_string(),
            )),
            result: Some(super::types::MCPResponseResult::ToolCall(result)),
            error: None,
        }
    }

    fn builtin_timeout_response(
        &self,
        server_id: &str,
        tool_name: &str,
    ) -> Result<MCPResponse, String> {
        let text = format!(
            "Tool {}__{} timed out after {} seconds.\n\nThis reflects a backend execution timeout, not invalid tool usage.\n\nYou can retry if the action is safe to repeat, or use a tool-specific status/check command if one exists.",
            server_id, tool_name, self.tool_timeout_seconds
        );

        Ok(Self::tool_call_response(
            super::types::MCPResult::informational_with_data(
                &text,
                serde_json::json!({
                    "timeout": true,
                    "server": server_id,
                    "tool": tool_name,
                    "sessionId": self.session_id,
                    "seconds": self.tool_timeout_seconds,
                }),
            ),
        ))
    }

    async fn missing_external_tool_response(
        &self,
        server_name: &str,
        tool_name: &str,
    ) -> MCPResponse {
        let result = crate::mcp::error_normalization::missing_external_tool_result(
            server_name,
            tool_name,
            &self.session_id,
        )
        .await;
        Self::tool_call_response(result)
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

    /// Call a tool through this proxy
    ///
    /// Routes the call to either:
    /// - Builtin server (if tool_name's service prefix matches a known builtin service)
    /// - External MCP server (stdio-based)
    ///
    /// # Arguments
    /// * `tool_name` - Full tool name (e.g., "attachments__addAttachment")
    /// * `args` - JSON arguments for the tool
    ///
    /// # Returns
    /// * `Ok(MCPResponse)` - Tool execution result
    /// * `Err(String)` - Error if tool not found or execution fails
    pub async fn call_tool(&self, tool_name: &str, args: Value) -> Result<MCPResponse, String> {
        // tool_timeout_seconds == 0 means timeout is disabled.
        // In that case run the future directly without a deadline so long-running
        // tools (e.g. builtin_swarm__awaitAgent) are never killed by the proxy.
        if self.tool_timeout_seconds == 0 {
            return match route_tool(tool_name)? {
                ToolRouting::Builtin {
                    server_id,
                    tool_name: real_tool_name,
                } => match self.builtin_servers.get(&server_id) {
                    Some(server) => {
                        log::debug!(
                            "Calling builtin tool '{}' for session '{}'",
                            tool_name,
                            self.session_id
                        );
                        let result = server
                            .call_tool(&real_tool_name, args, Some(self.session_id.clone()))
                            .await?;
                        Ok(Self::tool_call_response(result))
                    }
                    None => {
                        let available = self
                            .builtin_servers
                            .keys()
                            .map(|k| format!("'{}'", k))
                            .collect::<Vec<_>>()
                            .join(", ");
                        Err(format!(
                            "Built-in server '{}' not enabled in this session.\n\n\
                                     Available servers: [{}]\n\n\
                                     💡 To fix: Use tool__selectTools to turn \"{}\" on for this \
                                     session right away, or agent__updateAgent(id=\"<id>\", \
                                     builtinCapabilities:[..., \"{}\", ...]) to enable it for this \
                                     agent in future sessions.",
                            server_id, available, server_id, server_id
                        ))
                    }
                },
                ToolRouting::External {
                    server_name,
                    tool_name: real_tool_name,
                } => {
                    log::debug!(
                        "Routing to external MCP: '{}' for session '{}'",
                        tool_name,
                        self.session_id
                    );

                    if let Some(response) = self
                        .try_dispatch_external(&server_name, &real_tool_name, args)
                        .await
                    {
                        return response;
                    }

                    Ok(self
                        .missing_external_tool_response(&server_name, &real_tool_name)
                        .await)
                }
            };
        }

        let timeout_duration = std::time::Duration::from_secs(self.tool_timeout_seconds);

        // Wrap the entire execution in a timeout
        tokio::time::timeout(timeout_duration, async {
            match route_tool(tool_name)? {
                ToolRouting::Builtin {
                    server_id,
                    tool_name: real_tool_name,
                } => {
                    match self.builtin_servers.get(&server_id) {
                        Some(server) => {
                            log::debug!(
                                "Calling builtin tool '{}' for session '{}'",
                                tool_name,
                                self.session_id
                            );
                            let result = server
                                .call_tool(&real_tool_name, args, Some(self.session_id.clone()))
                                .await?;
                            // Convert MCPResult to MCPResponse with proper type
                            Ok(Self::tool_call_response(result))
                        }
                        None => {
                            let available = self
                                .builtin_servers
                                .keys()
                                .map(|k| format!("'{}'", k))
                                .collect::<Vec<_>>()
                                .join(", ");
                            Err(format!(
                                "Built-in server '{}' not enabled in this session.\n\n\
                                     Available servers: [{}]\n\n\
                                     💡 To fix: Use tool__selectTools to turn \"{}\" on for this \
                                     session right away, or agent__updateAgent(id=\"<id>\", \
                                     builtinCapabilities:[..., \"{}\", ...]) to enable it for this \
                                     agent in future sessions.",
                                server_id, available, server_id, server_id
                            ))
                        }
                    }
                }
                ToolRouting::External {
                    server_name,
                    tool_name: real_tool_name,
                } => {
                    // Route to external MCP manager or session-isolated manager
                    log::debug!(
                        "Routing to external MCP: '{}' for session '{}'",
                        tool_name,
                        self.session_id
                    );

                    if let Some(response) = self
                        .try_dispatch_external(&server_name, &real_tool_name, args)
                        .await
                    {
                        return response;
                    }

                    Ok(self
                        .missing_external_tool_response(&server_name, &real_tool_name)
                        .await)
                }
            }
        })
        .await
        .unwrap_or_else(|_| match route_tool(tool_name) {
            Ok(ToolRouting::Builtin {
                server_id,
                tool_name: real_tool_name,
            }) => self.builtin_timeout_response(&server_id, &real_tool_name),
            Ok(ToolRouting::External { .. }) => Err(format!(
                "Tool execution timed out after {} seconds",
                self.tool_timeout_seconds
            )),
            Err(e) => Err(e),
        })
    }

    /// Get the session ID this proxy is bound to
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Returns true if this proxy was lazily initialized for built-in tools only.
    pub fn is_builtin_only(&self) -> bool {
        self.is_builtin_only
    }

    /// Get list of available builtin tool IDs in sorted order.
    ///
    /// `builtin_servers` is a `HashMap`, so key order varies per instance.
    /// Sorting keeps the `tools` array byte-identical across sessions and
    /// restarts, which keeps provider prompt caches
    /// (`OpenAi::prompt_cache_key`) valid (issue #3315).
    pub fn builtin_tool_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.builtin_servers.keys().cloned().collect();
        ids.sort();
        ids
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

    /// Get the number of builtin servers
    pub fn builtin_server_count(&self) -> usize {
        self.builtin_servers.len()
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

    /// Get tools from a specific builtin server, sorted by their prefixed name.
    ///
    /// Sorting at this boundary makes the order independent of how each server
    /// builds its tool list, so `collect_available_tools` output stays
    /// byte-identical across sessions and restarts (issue #3315). Within one
    /// server the `{server_id}__` prefix is constant and tool names are
    /// unique, so this is a total order.
    pub fn get_builtin_server_tools(&self, server_id: &str) -> Vec<super::types::MCPTool> {
        self.builtin_servers
            .get(server_id)
            .map(|server| {
                let mut tools: Vec<super::types::MCPTool> = server
                    .tools()
                    .into_iter()
                    .map(|mut tool| {
                        // Normalize tool name to include builtin prefix and server ID
                        // This ensures the orchestrator can correctly route the tool call back to this proxy
                        // format: builtin_{server_id}__{tool_name}
                        tool.name = format!("{}__{}", server_id, tool.name);
                        tool
                    })
                    .collect();
                tools.sort_by(|left, right| left.name.cmp(&right.name));
                tools
            })
            .unwrap_or_default()
    }

    /// Attempts to dispatch a tool call to an external MCP server (HTTP or Stdio).
    ///
    /// # Returns
    /// * `Some(result)` if the server was found and the call was dispatched
    /// * `None` if no external server with that name is registered in this session
    async fn try_dispatch_external(
        &self,
        server_name: &str,
        real_tool_name: &str,
        args: Value,
    ) -> Option<Result<MCPResponse, String>> {
        if self.session_managers.http.has_server(server_name).await {
            log::debug!("Routing to session-isolated HTTP server: {}", server_name);
            let response = match self
                .session_managers
                .http
                .call_tool(server_name, real_tool_name, args)
                .await
            {
                Ok(resp) => resp,
                Err(e) => {
                    let result = external_tool_error_result(
                        "Call External Tool",
                        server_name,
                        real_tool_name,
                        ExternalMcpErrorCategory::Transport,
                        &e.to_string(),
                        vec![
                            "Verify the HTTP MCP server URL and headers are valid".to_string(),
                            "If this server is session-scoped, ensure it is enabled for this agent/session".to_string(),
                            "Use tool__listServers to inspect the current session's callable tool set".to_string(),
                        ],
                    );
                    MCPResponse {
                        jsonrpc: "2.0".to_string(),
                        id: Some(super::types::JsonRpcId::String(
                            uuid::Uuid::new_v4().to_string(),
                        )),
                        result: Some(super::types::MCPResponseResult::ToolCall(result)),
                        error: None,
                    }
                }
            };
            return Some(Ok(response));
        }

        if self.session_managers.stdio.has_server(server_name) {
            log::debug!("Routing to session-isolated Stdio server: {}", server_name);
            let response = match self
                .session_managers
                .stdio
                .call_tool(server_name, real_tool_name, args)
                .await
            {
                Ok(resp) => resp,
                Err(e) => {
                    let result = external_tool_error_result(
                        "Call External Tool",
                        server_name,
                        real_tool_name,
                        ExternalMcpErrorCategory::Transport,
                        &e.to_string(),
                        vec![
                            "Verify the MCP server command can be spawned".to_string(),
                            "Check server stderr logs for startup errors".to_string(),
                            "Use tool__listServers to inspect the current session's callable tool set"
                                .to_string(),
                        ],
                    );
                    MCPResponse {
                        jsonrpc: "2.0".to_string(),
                        id: Some(super::types::JsonRpcId::String(
                            uuid::Uuid::new_v4().to_string(),
                        )),
                        result: Some(super::types::MCPResponseResult::ToolCall(result)),
                        error: None,
                    }
                }
            };
            return Some(Ok(response));
        }

        None
    }

    /// Flatten a per-server tool cache into a deterministic order: servers in
    /// sorted `server_name` order, tools within each server sorted by name.
    ///
    /// The caches are `HashMap`s whose iteration order varies per instance.
    /// Sorting keeps `collect_available_tools` byte-identical across sessions
    /// and restarts so provider prompt caches stay valid (issue #3315).
    fn sorted_cached_tools(cache: &HashMap<String, Vec<MCPTool>>) -> Vec<MCPTool> {
        let mut entries: Vec<(&String, &Vec<MCPTool>)> = cache.iter().collect();
        entries.sort_unstable_by_key(|(server_name, _)| *server_name);
        let mut tools = Vec::new();
        for (_, server_tools) in entries {
            let mut sorted = server_tools.clone();
            sorted.sort_by(|left, right| left.name.cmp(&right.name));
            tools.extend(sorted);
        }
        tools
    }

    /// Get cached tools from session-isolated stdio servers
    ///
    /// Returns tools that were fetched during session creation (eager tool discovery).
    /// These tools are from stdio servers that are spawned per-session for isolation.
    ///
    /// # Returns
    /// * `Vec<MCPTool>` - All cached tools from all session stdio servers, in deterministic order
    pub async fn get_session_stdio_tools(&self) -> Vec<MCPTool> {
        let cache = self.session_stdio_tool_cache.read().await;
        Self::sorted_cached_tools(&cache)
    }

    /// Set cached tools for a specific session-isolated stdio server
    ///
    /// This is called during session creation to store tools fetched from
    /// eagerly-spawned stdio servers.
    ///
    /// # Arguments
    /// * `server_name` - Name of the stdio server
    /// * `tools` - List of tools from that server
    pub async fn set_session_stdio_tools(&self, server_name: String, tools: Vec<MCPTool>) {
        let mut cache = self.session_stdio_tool_cache.write().await;
        cache.insert(server_name, tools);
    }

    /// Get cached tools from session-isolated HTTP servers, in deterministic order
    pub async fn get_session_http_tools(&self) -> Vec<MCPTool> {
        let cache = self.session_http_tool_cache.read().await;
        Self::sorted_cached_tools(&cache)
    }

    /// Set cached tools for a specific session-isolated HTTP server
    pub async fn set_session_http_tools(&self, server_name: String, tools: Vec<MCPTool>) {
        let mut cache = self.session_http_tool_cache.write().await;
        cache.insert(server_name, tools);
    }

    /// Check if HTTP tools are cached for a specific server in this session
    ///
    /// # Arguments
    /// * `server_name` - Name of the HTTP server to check
    ///
    /// # Returns
    /// * `bool` - true if tools are cached, false otherwise
    pub async fn has_http_tools_cached(&self, server_name: &str) -> bool {
        let cache = self.session_http_tool_cache.read().await;
        cache.contains_key(server_name)
    }

    /// Get session-specific HTTP manager
    pub fn get_http_manager(&self) -> &Arc<HttpSessionManager> {
        &self.session_managers.http
    }

    /// Get session-specific Stdio manager
    pub fn get_stdio_manager(&self) -> &Arc<SessionMCPManager> {
        &self.session_managers.stdio
    }

    /// Call a builtin server method directly through the session-bound proxy instance.
    ///
    /// This is the **internal UI-only write path** for operations that must not be
    /// exposed as agent tools (e.g. add/delete attachment). Bypassing the agent-visible
    /// tool surface while still routing through the same session-bound server instance
    /// ensures that `recent_uploads` tracking, BM25 search index, and all other
    /// in-memory state are kept in sync with subsequent agent reads (`list`,
    /// `search`).
    ///
    /// # Arguments
    /// * `server_id` - Builtin server key (e.g. `"attachments"`)
    /// * `method` - Method name dispatched to `BuiltinMCPServer::call_tool` (e.g. `"addAttachment"`)
    /// * `args`   - JSON arguments forwarded verbatim
    ///
    /// # Errors
    /// Returns `Err` if the server is not registered for this session, or if the
    /// underlying `call_tool` returns an error.
    pub async fn call_builtin_internal(
        &self,
        server_id: &str,
        method: &str,
        args: Value,
    ) -> Result<super::types::MCPResult, String> {
        let server = self.builtin_servers.get(server_id).ok_or_else(|| {
            let available = self
                .builtin_servers
                .keys()
                .map(|k| format!("'{}'", k))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "Built-in server '{}' not enabled in this session (available: [{}])",
                server_id, available
            )
        })?;

        server
            .call_tool(method, args, Some(self.session_id.clone()))
            .await
    }

    /// Collect service contexts from all builtin servers
    ///
    /// Queries all registered builtin servers in parallel. Servers that report
    /// no active state via `has_active_state()` are skipped to avoid
    /// unnecessary DB round-trips when context would be empty.
    ///
    /// # Returns
    /// * `HashMap<String, ServiceContext>` - Map of tool_id -> ServiceContext
    pub async fn get_service_contexts(
        &self,
        assistant_id: Option<&str>,
    ) -> HashMap<String, ServiceContext> {
        let options = serde_json::to_value(crate::mcp::types::ServiceContextOptions {
            session_id: Some(self.session_id.clone()),
            assistant_id: assistant_id.map(str::to_string),
        })
        .ok();

        let futures: Vec<_> = self
            .builtin_servers
            .iter()
            .map(|(tool_id, server)| {
                let tool_id = tool_id.clone();
                let options = options.clone();
                async move {
                    if !server.has_active_state().await {
                        return None;
                    }
                    let context = server.get_service_context(options.as_ref()).await;
                    Some((tool_id, context))
                }
            })
            .collect();

        let mut contexts: HashMap<String, ServiceContext> = futures::future::join_all(futures)
            .await
            .into_iter()
            .flatten()
            .collect();

        if let Some(channel_context) = self.get_channel_service_context().await {
            contexts.insert("external_channels".to_string(), channel_context);
        }

        log::debug!(
            "Collected {} service contexts for session '{}' (parallel)",
            contexts.len(),
            self.session_id
        );

        contexts
    }

    async fn get_channel_service_context(&self) -> Option<ServiceContext> {
        let mut channels = self.session_managers.stdio.list_channel_metadata().await;
        channels.extend(self.session_managers.http.list_channel_metadata().await);

        if channels.is_empty() {
            return None;
        }

        channels.sort_by(|left, right| left.server_name.cmp(&right.server_name));

        let mut prompt = "\n\n## Channels\n".to_string();

        for channel in channels {
            prompt.push_str(&format!("\n### {}\n", channel.server_name));
            prompt.push_str("- This external MCP server can proactively inject channel messages into the session.\n");

            if channel.supports_permission_relay {
                prompt.push_str("- It also advertises remote permission relay support.\n");
            }

            if let Some(instructions) = channel.instructions.as_deref() {
                prompt.push_str("- Channel-specific instructions:\n");
                prompt.push_str(instructions.trim());
                prompt.push('\n');
            }
        }

        Some(ServiceContext::new(prompt).with_volatility(ContextVolatility::Stable))
    }
}

/// Test-only helpers for the deterministic-ordering regression tests (issue #3315).
#[cfg(test)]
impl MCPServiceProxy {
    /// Build a proxy with the given builtin servers and empty external tool
    /// caches, without the database and session-manager fixtures that
    /// [`Self::create`] needs. Builtin servers are inserted in the given order
    /// so tests can prove ordering does not depend on `HashMap` iteration.
    pub(crate) fn for_test(
        session_id: &str,
        builtin_servers: Vec<(String, Box<dyn BuiltinMCPServer>)>,
    ) -> Self {
        let (channel_event_tx, _channel_rx) =
            crate::mcp::session_isolation::channel_events::create_channel_event_bus();
        Self {
            session_id: session_id.to_string(),
            builtin_servers: builtin_servers
                .into_iter()
                .map(|(key, server)| (key, Arc::from(server)))
                .collect(),
            session_stdio_tool_cache: Arc::new(RwLock::new(HashMap::new())),
            session_http_tool_cache: Arc::new(RwLock::new(HashMap::new())),
            session_managers: SessionManagers {
                http: Arc::new(HttpSessionManager::new(
                    session_id.to_string(),
                    HashMap::new(),
                )),
                stdio: Arc::new(SessionMCPManager::new(
                    session_id.to_string(),
                    HashMap::new(),
                    crate::mcp::session_isolation_config::SessionIsolationConfig::default(),
                    std::path::PathBuf::new(),
                    channel_event_tx,
                )),
            },
            tool_timeout_seconds: 30,
            is_builtin_only: false,
            configured_mcp_server_ids: Arc::new(RwLock::new(Vec::new())),
        }
    }
}
