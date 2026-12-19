//! Tool-call dispatch for [`MCPServiceProxy`]: routing a call to a builtin
//! or session-isolated external server, applying the tool timeout, and
//! shaping the JSON-RPC response.

use super::routing::{route_tool, ToolRouting};
use crate::mcp::error_normalization::{external_tool_error_result, ExternalMcpErrorCategory};
use crate::mcp::types::MCPResponse;
use serde_json::Value;

impl super::MCPServiceProxy {
    fn tool_call_response(result: crate::mcp::types::MCPResult) -> MCPResponse {
        MCPResponse {
            jsonrpc: "2.0".to_string(),
            id: Some(crate::mcp::types::JsonRpcId::String(
                uuid::Uuid::new_v4().to_string(),
            )),
            result: Some(crate::mcp::types::MCPResponseResult::ToolCall(result)),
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
            crate::mcp::types::MCPResult::informational_with_data(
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
    ) -> Result<crate::mcp::types::MCPResult, String> {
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
                        id: Some(crate::mcp::types::JsonRpcId::String(
                            uuid::Uuid::new_v4().to_string(),
                        )),
                        result: Some(crate::mcp::types::MCPResponseResult::ToolCall(result)),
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
                        id: Some(crate::mcp::types::JsonRpcId::String(
                            uuid::Uuid::new_v4().to_string(),
                        )),
                        result: Some(crate::mcp::types::MCPResponseResult::ToolCall(result)),
                        error: None,
                    }
                }
            };
            return Some(Ok(response));
        }

        None
    }
}
