//! Builtin tool, attachment, and service-context passthrough commands.

use crate::agent::AgentSessionManager;
use crate::mcp::types::{MCPTool, ServiceContext};
use crate::services::AgentService;
use std::collections::HashMap;
use tauri::{command, State};

/// Call a builtin tool directly via proxy_manager (for testing and direct execution)
/// Returns the unwrapped MCPResult (not the full MCPResponse wrapper)
#[command]
pub async fn agent_call_builtin_tool(
    session_id: String,
    tool_name: String,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    AgentService::call_builtin_tool(session_id, tool_name, args).await
}

/// Save an attachment to the session-scoped attachment store via an internal UI-only API.
#[command]
pub async fn agent_add_attachment(
    session_id: String,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    AgentService::add_attachment(session_id, args).await
}

/// Delete an attachment from the session-scoped attachment store via an internal UI-only API.
#[command]
pub async fn agent_delete_attachment(
    session_id: String,
    args: serde_json::Value,
) -> Result<serde_json::Value, String> {
    AgentService::delete_attachment(session_id, args).await
}

/// Get service contexts for a session
#[command]
pub async fn agent_get_service_contexts(
    session_id: String,
) -> Result<HashMap<String, ServiceContext>, String> {
    AgentService::get_service_contexts(session_id).await
}

/// Get available tools for a specific agent session
/// Returns the filtered tool list based on agent configuration
/// This ensures UI displays the same tools that LLM can actually use
#[command]
pub async fn agent_get_available_tools(
    manager: State<'_, AgentSessionManager>,
    session_id: String,
) -> Result<Vec<MCPTool>, String> {
    manager.get_available_tools(&session_id).await
}

/// Get available tools for a session
#[command]
pub async fn agent_get_tools(
    manager: State<'_, AgentSessionManager>,
    session_id: String,
) -> Result<Vec<MCPTool>, String> {
    manager.get_tools_for_session(&session_id).await
}
