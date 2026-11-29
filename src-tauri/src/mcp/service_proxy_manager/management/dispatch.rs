//! Tool-call dispatch through the session proxy and channel-server queries
//! used by permission relay routing.

use super::MCPServiceProxyManager;
use crate::mcp::builtin::service_id::BuiltinServiceId;
use crate::mcp::types::MCPResponse;

impl MCPServiceProxyManager {
    /// Session-level tool dispatch (UI `agent_call_builtin_tool`, MCP handler
    /// pass-through). These calls are not owned by a workflow execution, so
    /// they carry no execution id of their own: they capture the current id
    /// at entry only to guard their own await windows (proxy creation,
    /// readiness), and are rejected if the session's execution moves while
    /// they are resolving. Workflow tool batches must use
    /// [`Self::call_tool_with_execution`] instead, which carries the id
    /// captured when the execution started and therefore also rejects a
    /// stale dispatch that enters after the terminate (#3131 G1.1).
    pub async fn call_tool(
        &self,
        session_id: &str,
        tool_name: &str,
        args: serde_json::Value,
    ) -> Result<MCPResponse, String> {
        let execution = self.session_execution(session_id).await;
        self.call_tool_with_execution(session_id, execution, tool_name, args)
            .await
    }

    /// Call a tool with the workflow-execution id its caller belongs to.
    ///
    /// This is the entry point for tool execution from agent workflows. The
    /// caller captures `workflow_execution` when its execution starts (the id
    /// `begin_session_execution` returned) and carries it through the tool
    /// batch and any approval or hook awaits; this function compares that
    /// carried value against the session's live execution at entry and again
    /// after readiness waits. A terminate (or a newer execution) invalidates
    /// the carried id no matter when the dispatch reaches this point, so a
    /// stale call cannot lazily recreate proxies or spawn resources
    /// (#3131 G1.1, replacing the #2633 fence).
    ///
    /// # Arguments
    /// * `session_id` - The session making the tool call
    /// * `workflow_execution` - The execution id this dispatch belongs to
    /// * `tool_name` - Name of the tool to invoke (e.g., "attachments__addAttachment" or "filesystem__read_file")
    /// * `args` - JSON arguments for the tool
    ///
    /// # Returns
    /// * `Ok(MCPResponse)` - Tool execution result
    /// * `Err(String)` - Error if the execution moved, the proxy was not
    ///   found, or tool execution fails
    pub async fn call_tool_with_execution(
        &self,
        session_id: &str,
        workflow_execution: u64,
        tool_name: &str,
        args: serde_json::Value,
    ) -> Result<MCPResponse, String> {
        // Reject at entry: a stale execution that reaches this point after
        // the terminate never reads the new id, because it carries its own.
        self.reject_if_execution_moved(session_id, workflow_execution)
            .await?;

        let is_builtin = tool_name
            .split_once("__")
            .map(|(server, _)| BuiltinServiceId::from_alias(server).is_some())
            .unwrap_or(false);

        let proxy = match self.get_proxy(session_id).await {
            Some(proxy) if !is_builtin && proxy.is_builtin_only() => {
                log::debug!(
                    "Upgrading lazy builtin-only proxy for session {} before external tool '{}'",
                    session_id,
                    tool_name
                );
                let active_sessions = self.list_sessions().await;
                self.ensure_configured_proxy(session_id, None)
                    .await
                    .map_err(|error| {
                        log::error!(
                            "Failed to ensure configured proxy for session {} before external tool '{}': {}. Active sessions: {:?}",
                            session_id,
                            tool_name,
                            error,
                            active_sessions
                        );
                        error
                    })?
            }
            Some(proxy) => proxy,
            None => {
                let active_sessions = self.list_sessions().await;
                if is_builtin {
                    log::debug!(
                        "No proxy for session {}, attempting lazy builtin proxy init",
                        session_id
                    );
                    self.ensure_builtin_proxy(session_id).await.map_err(|error| {
                        log::error!(
                            "Failed to lazily init builtin proxy for session {}: {}. Active sessions: {:?}",
                            session_id,
                            error,
                            active_sessions
                        );
                        format!("Session context not found or expired (ID: {})", session_id)
                    })?
                } else {
                    log::debug!(
                        "Ensuring config-aware proxy for session {} before external tool '{}'",
                        session_id,
                        tool_name
                    );
                    self.ensure_configured_proxy(session_id, None)
                        .await
                        .map_err(|error| {
                            log::error!(
                                "Failed to ensure configured proxy for session {} before external tool '{}': {}. Active sessions: {:?}",
                                session_id,
                                tool_name,
                                error,
                                active_sessions
                            );
                            error
                        })?
                }
            }
        };

        if !is_builtin {
            let timeout_secs = self.startup_timeout_secs().await;
            self.wait_until_proxy_ready(session_id, timeout_secs)
                .await
                .map_err(|e| format!("Proxy not ready for external tool '{}': {}", tool_name, e))?;
        }

        // Re-check after resolution and readiness waits: a terminate (or a
        // newer execution) can land while this dispatch is still awaiting, and
        // a proxy that was created during the wait must never be handed a tool
        // call from an execution that is no longer live (issue #3131).
        self.reject_if_execution_moved(session_id, workflow_execution)
            .await?;

        proxy.call_tool(tool_name, args).await
    }

    /// Returns true if the session currently has at least one channel-capable external server
    /// that advertises remote permission relay support.
    pub async fn session_has_permission_relay_channels(&self, session_id: &str) -> bool {
        let stdio_manager = {
            let stdio_managers = self.session_stdio_managers.read().await;
            stdio_managers.get(session_id).cloned()
        };

        if let Some(manager) = stdio_manager {
            if manager
                .list_channel_metadata()
                .await
                .into_iter()
                .any(|channel| channel.supports_permission_relay)
            {
                return true;
            }
        }

        let http_manager = {
            let http_managers = self.session_http_managers.read().await;
            http_managers.get(session_id).cloned()
        };

        if let Some(manager) = http_manager {
            return manager
                .list_channel_metadata()
                .await
                .into_iter()
                .any(|channel| channel.supports_permission_relay);
        }

        false
    }

    /// Returns true if the session currently has a connected channel-capable server with the
    /// given server name.
    pub async fn session_has_channel_server(&self, session_id: &str, server_name: &str) -> bool {
        let stdio_manager = {
            let stdio_managers = self.session_stdio_managers.read().await;
            stdio_managers.get(session_id).cloned()
        };

        if let Some(manager) = stdio_manager {
            if manager
                .list_channel_metadata()
                .await
                .into_iter()
                .any(|channel| channel.server_name == server_name)
            {
                return true;
            }
        }

        let http_manager = {
            let http_managers = self.session_http_managers.read().await;
            http_managers.get(session_id).cloned()
        };

        if let Some(manager) = http_manager {
            return manager
                .list_channel_metadata()
                .await
                .into_iter()
                .any(|channel| channel.server_name == server_name);
        }

        false
    }

    pub async fn broadcast_channel_permission_request(
        &self,
        session_id: &str,
        request: crate::mcp::types::ChannelPermissionRequest,
    ) -> Result<(), String> {
        let stdio_manager = {
            let stdio_managers = self.session_stdio_managers.read().await;
            stdio_managers.get(session_id).cloned()
        };

        let Some(manager) = stdio_manager else {
            return Ok(());
        };

        manager
            .broadcast_permission_request(request)
            .await
            .map_err(|error| error.to_string())
    }
}
