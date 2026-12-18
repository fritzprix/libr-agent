mod open;
mod slash_commands;
mod user_prompts;

pub use open::agent_open_session;
pub use slash_commands::{agent_execute_command, agent_list_plugin_commands};
pub use user_prompts::{agent_cancel_user_prompt, agent_get_user_prompt, agent_submit_user_prompt};

use super::contracts::{
    AgentResponse, AgentSessionListResponse, CreateAgentSessionRequest,
    CreateAgentSessionWithMessageRequest, ListAgentSessionsRequest, UpdateAgentConfigRequest,
};
use crate::agent::{AgentSessionManager, ExecutionMode};
use crate::mcp::types::{MCPTool, ServiceContext};
use crate::repositories::session_repository::SessionRepository;
use crate::repositories::SessionMetadata;
use crate::server::session_ownership;
use crate::services::agent_service::fork::ForkSessionParams;
use crate::services::agent_service::remove_lineage;
use crate::services::AgentService;
use crate::state::get_session_repository;
use open::resolve_tauri_session_ref;
use std::collections::HashMap;
use tauri::{command, State};

const DEFAULT_SESSION_LIST_LIMIT: u64 = 20;
const MAX_SESSION_LIST_LIMIT: u64 = 200;

/// Create a new agent session
#[command]
pub async fn agent_create_session(
    manager: State<'_, AgentSessionManager>,
    request: CreateAgentSessionRequest,
) -> Result<SessionMetadata, String> {
    let created = AgentService::create_session(&manager, request).await?;
    // Host path: creating a session is opening it, so this process owns it
    // for its run (#2856). The id is brand new, so the claim cannot fail.
    let _ = session_ownership::claim(&created.id).await;
    Ok(created)
}

/// Resume an existing agent session
///
/// This is an explicit user resume command. Automatic resumes (scheduled runner,
/// message-send auto-resume) go through `AgentSessionManager::resume_session`
/// directly. `agent_open_session` intentionally does not resume: merely viewing
/// a terminated session must not revive it.
#[command]
pub async fn agent_resume_session(
    manager: State<'_, AgentSessionManager>,
    session_id: String,
) -> Result<SessionMetadata, String> {
    // Resuming is opening: refused while another live process owns it (#2856).
    session_ownership::claim(&session_id).await?;
    manager.resume_session(&session_id).await
}

/// Initialize session with messages from database
#[command]
pub async fn agent_init_session_with_messages(
    manager: State<'_, AgentSessionManager>,
    session_id: String,
) -> Result<AgentResponse, String> {
    manager.init_session_with_messages(&session_id).await?;

    Ok(AgentResponse {
        success: true,
        message: format!("Session initialized with messages: {}", session_id),
        data: None,
    })
}

/// Create a new session and IMMEDIATELY start the workflow with an initial message
/// This is used for "Draft Mode" where the session is created only when the first message is sent.
#[command]
pub async fn agent_create_session_with_initial_message(
    manager: State<'_, AgentSessionManager>,
    request: CreateAgentSessionWithMessageRequest,
) -> Result<AgentResponse, String> {
    // Host path: this process opens the new session (#2856).
    let session_id = request.session_id.clone();
    session_ownership::claim(&session_id).await?;
    let result = AgentService::create_session_with_initial_message(&manager, request).await;
    if result.is_err() {
        // No session was created, so no ownership row may outlive the call.
        session_ownership::release_session(&session_id).await;
    }
    result
}

/// Update session model/provider/assistant binding for a session
#[command]
pub async fn agent_update_session_config(
    manager: State<'_, AgentSessionManager>,
    request: UpdateAgentConfigRequest,
) -> Result<AgentResponse, String> {
    manager
        .update_session_config(
            request.session_id.clone(),
            request.model,
            request.provider,
            request.assistant_id,
            request.recursive,
            "picker",
        )
        .await?;

    Ok(AgentResponse {
        success: true,
        message: format!("Agent config updated for session: {}", request.session_id),
        data: None,
    })
}

/// Get session metadata (accepts exact id or unique legacy short / `session-{…}` ref).
#[command]
pub async fn agent_get_session(
    manager: State<'_, AgentSessionManager>,
    session_id: String,
) -> Result<Option<SessionMetadata>, String> {
    let resolved = match resolve_tauri_session_ref(&session_id).await {
        Ok(id) => id,
        Err(_) => return Ok(None),
    };
    manager.get_session(&resolved).await
}

/// Get all sessions
#[command]
pub async fn agent_get_all_sessions(
    manager: State<'_, AgentSessionManager>,
) -> Result<Vec<SessionMetadata>, String> {
    manager.get_all_sessions().await
}

/// List sessions by latest activity using cursor pagination.
#[command]
pub async fn agent_list_sessions(
    manager: State<'_, AgentSessionManager>,
    request: Option<ListAgentSessionsRequest>,
) -> Result<AgentSessionListResponse, String> {
    let request = request.unwrap_or(ListAgentSessionsRequest {
        cursor: None,
        limit: None,
        search: None,
        bookmarked_only: None,
        status: None,
        scheduled_only: None,
    });
    let limit = request
        .limit
        .unwrap_or(DEFAULT_SESSION_LIST_LIMIT)
        .clamp(1, MAX_SESSION_LIST_LIMIT);
    let search = request
        .search
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let bookmarked_only = request.bookmarked_only.unwrap_or(false);
    let status = request
        .status
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let scheduled_only = request.scheduled_only.unwrap_or(false);

    let mut response: AgentSessionListResponse = manager
        .list_sessions(
            request.cursor.map(Into::into),
            limit,
            search,
            bookmarked_only,
            status,
            scheduled_only,
        )
        .await
        .map(Into::into)?;
    // Host path: report sessions owned by *other* processes so the GUI list
    // can show them and refuse entry (#2856). One batched liveness read for
    // the whole page instead of a probe per row (#2856 G1.2).
    let ids: Vec<String> = response
        .items
        .iter()
        .map(|item| item.session.id.clone())
        .collect();
    let elsewhere = session_ownership::open_elsewhere_ids(&ids).await;
    // #3435: the waiting-for-slot flag is this process's in-memory runtime
    // state, enriched next to the ownership view.
    let waiting = crate::agent::state::waiting_for_slot_ids(&manager.active_sessions_arc()).await;
    for item in &mut response.items {
        item.open_elsewhere = elsewhere.contains(&item.session.id);
        item.waiting_for_slot = waiting.contains(&item.session.id);
    }
    Ok(response)
}

/// Count sessions matching the search/bookmark/status filters, across all pages.
/// Takes the same optional request as `agent_list_sessions`; `cursor` and `limit`
/// are ignored (#3353).
#[command]
pub async fn agent_count_sessions(
    manager: State<'_, AgentSessionManager>,
    request: Option<ListAgentSessionsRequest>,
) -> Result<u64, String> {
    let request = request.unwrap_or(ListAgentSessionsRequest {
        cursor: None,
        limit: None,
        search: None,
        bookmarked_only: None,
        status: None,
        scheduled_only: None,
    });
    let search = request
        .search
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let bookmarked_only = request.bookmarked_only.unwrap_or(false);
    let status = request
        .status
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let scheduled_only = request.scheduled_only.unwrap_or(false);

    manager
        .count_sessions(search, bookmarked_only, status, scheduled_only)
        .await
}

/// List sessions with unread attention for the notifications UI.
#[command]
pub async fn agent_list_attention_sessions(
    manager: State<'_, AgentSessionManager>,
) -> Result<Vec<SessionMetadata>, String> {
    manager.list_attention_sessions().await
}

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

/// Delete an agent session and all its data
#[command]
pub async fn agent_delete_session(
    manager: State<'_, AgentSessionManager>,
    session_id: String,
) -> Result<AgentResponse, String> {
    let deleted_ids = manager.delete_session(session_id.clone()).await?;
    for deleted_id in &deleted_ids {
        remove_lineage(deleted_id).await;
    }

    Ok(AgentResponse {
        success: true,
        message: format!("Session deleted: {}", session_id),
        data: Some(serde_json::json!(deleted_ids)),
    })
}

/// Delete only this session, orphaning its direct children as top-level sessions
#[command]
pub async fn agent_delete_session_only(
    manager: State<'_, AgentSessionManager>,
    session_id: String,
) -> Result<AgentResponse, String> {
    let (deleted_id, orphaned_ids) = manager.delete_session_only(session_id.clone()).await?;
    remove_lineage(&deleted_id).await;

    Ok(AgentResponse {
        success: true,
        message: format!("Session deleted (children orphaned): {}", deleted_id),
        data: Some(serde_json::json!({
            "deletedId": deleted_id,
            "orphanedIds": orphaned_ids
        })),
    })
}

/// Fork a session into a new independent session containing the conversation
/// up to and including `up_to_message_id` (#3638).
///
/// The new session shares the source workspace directory and records
/// `forked_from` = source session id. `parent_session_id` stays empty: a UI
/// fork branches the conversation, it is not a child delegation. Returns the
/// new session id.
#[command]
pub async fn agent_fork_session(
    session_id: String,
    up_to_message_id: Option<String>,
) -> Result<String, String> {
    let new_id = AgentService::fork_session(ForkSessionParams {
        source_session_id: session_id,
        up_to_message_id,
        parent_session_id: None,
        name: None,
    })
    .await?;
    // Emit resource updated event for frontend cache revalidation so the
    // sidebar session list (useSessionListEventSync) picks up the new session
    // right after the fork navigates to it (#3638, matching creation.rs).
    crate::agent::events::emit_resource_updated("session", "create", Some(new_id.clone()));
    Ok(new_id)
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

/// Clear this session's tool override and go back to the assistant default (#3522).
///
/// Requires a person: the agent's own reset runs through `tool__selectTools`,
/// which is approval-gated. Guarded like `reload_session` — refused while the
/// session is busy, queued, provisioning, transitioning, or compacting.
#[command]
pub async fn agent_reset_session_tool_override(
    manager: State<'_, AgentSessionManager>,
    session_id: String,
) -> Result<(), String> {
    let resolved = resolve_tauri_session_ref(&session_id).await?;
    manager.reset_session_tool_override(&resolved).await
}

/// Clear all agent sessions (used for "Clear All Sessions" feature)
#[command]
pub async fn agent_clear_all_sessions(
    manager: State<'_, AgentSessionManager>,
) -> Result<AgentResponse, String> {
    let count = AgentService::clear_all_sessions(&manager).await?;

    Ok(AgentResponse {
        success: true,
        message: format!("Cleared {} sessions", count),
        data: None,
    })
}

/// Toggle the bookmark flag on a session
#[command]
pub async fn agent_toggle_session_bookmark(
    session_id: String,
    bookmarked: bool,
) -> Result<(), String> {
    let repo = get_session_repository();
    repo.toggle_bookmark(&session_id, bookmarked)
        .await
        .map_err(|e| format!("Failed to toggle bookmark: {}", e))
}

/// Update the user-visible session title.
#[command]
pub async fn agent_update_session_name(
    manager: State<'_, AgentSessionManager>,
    session_id: String,
    name: String,
) -> Result<(), String> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err("Session title cannot be empty".to_string());
    }

    let normalized_name = trimmed_name.to_string();
    let repo = get_session_repository();
    repo.update_name(&session_id, normalized_name.clone())
        .await
        .map_err(|e| format!("Failed to update session title: {}", e))?;

    let active_sessions = manager.active_sessions_arc();
    let mut active = active_sessions.write().await;
    if let Some(session) = active.get_mut(&session_id) {
        session.metadata.name = Some(normalized_name);
    }
    drop(active);

    crate::agent::events::emit_resource_updated("session", "update", Some(session_id));

    Ok(())
}

/// Mark a session as viewed at the current time.
#[command]
pub async fn agent_mark_session_viewed(
    session_id: String,
    viewed_at: Option<i64>,
) -> Result<(), String> {
    let repo = get_session_repository();
    let viewed_at = viewed_at.unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
    repo.update_last_viewed_at(&session_id, viewed_at)
        .await
        .map_err(|e| format!("Failed to update last viewed timestamp: {}", e))
}

/// Set the exclusive execution mode for a session.
///
/// Returns tool-call IDs auto-approved as a side effect of the mode change.
#[command]
pub async fn agent_set_execution_mode(
    manager: State<'_, AgentSessionManager>,
    session_id: String,
    mode: String,
) -> Result<Vec<String>, String> {
    manager
        .set_execution_mode(&session_id, mode.parse::<ExecutionMode>()?)
        .await
}

/// Factory reset the agent system (used for "Reset All Data & Settings" feature)
/// Deletes all sessions, assistants, playbooks, mcp servers, and logs.
#[command]
pub async fn agent_factory_reset(
    manager: State<'_, AgentSessionManager>,
) -> Result<AgentResponse, String> {
    AgentService::factory_reset(&manager).await?;

    Ok(AgentResponse {
        success: true,
        message: "Factory reset completed successfully".to_string(),
        data: None,
    })
}

/// Get direct child session IDs for a parent session
#[command]
pub async fn agent_get_child_session_ids(
    _manager: State<'_, AgentSessionManager>,
    session_id: String,
) -> Result<Vec<String>, String> {
    let repo = crate::state::get_session_repository();
    repo.get_child_session_ids(&session_id)
        .await
        .map_err(|e| format!("Failed to get child sessions: {}", e))
}

/// Get direct child session metadata for a parent session (for tree expand lazy-load).
#[command]
pub async fn agent_get_child_sessions(
    _manager: State<'_, AgentSessionManager>,
    session_id: String,
) -> Result<Vec<SessionMetadata>, String> {
    let repo = crate::state::get_session_repository();
    repo.get_child_sessions(&session_id)
        .await
        .map_err(|e| format!("Failed to get child sessions: {}", e))
}

/// Get all descendant session IDs (recursive) for a parent session
#[command]
pub async fn agent_get_descendant_session_ids(
    _manager: State<'_, AgentSessionManager>,
    session_id: String,
) -> Result<Vec<String>, String> {
    crate::services::SessionCleanupService::collect_descendant_ids(&session_id).await
}
