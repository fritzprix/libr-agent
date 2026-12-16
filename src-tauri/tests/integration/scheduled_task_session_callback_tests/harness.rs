// Shared imports and helpers for the scheduled_task_session_callback_tests parts.

pub use tauri_mcp_agent_lib::mcp::types::MCPContent;
pub use tauri_mcp_agent_lib::repositories::{
    ScheduledTaskRepository, SessionMetadata, SessionRepository, SessionStatus,
    SqliteScheduledTaskRepository, SqliteSessionRepository,
};

pub fn extract_text_content(result: &tauri_mcp_agent_lib::mcp::types::MCPResult) -> String {
    result
        .content
        .as_ref()
        .expect("text content expected")
        .iter()
        .filter_map(|content| match content {
            MCPContent::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
pub use tauri_mcp_agent_lib::agent::ExecutionMode;
pub use tauri_mcp_agent_lib::entity::scheduled_task::Model as ScheduledTaskModel;
pub use tauri_mcp_agent_lib::scheduled::{
    paused_one_shot_remaining_ms, session_callback_display_next_run_at, TASK_CATEGORY_GLOBAL,
    TASK_CATEGORY_SESSION,
};
pub use tauri_mcp_agent_lib::services::scheduled_task_service::{
    CreateScheduledTaskInput, ScheduledTaskGovernanceSettings, ScheduledTaskService,
};

pub fn make_session(session_id: &str, assistant_id: &str) -> SessionMetadata {
    SessionMetadata {
        id: session_id.to_string(),
        name: Some("Callback Session".to_string()),
        status: SessionStatus::Idle,
        model: "gpt-4.1".to_string(),
        provider: "openai".to_string(),
        assistant_id: Some(assistant_id.to_string()),
        parent_session_id: None,
        lineage_id: None,
        depth: None,
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: 1,
        updated_at: 1,
        last_viewed_at: None,
        last_message_at: None,
        last_attention_at: None,
        last_attention_reason: None,
        is_bookmarked: false,
        execution_mode: ExecutionMode::Normal,
        workspace_override: None,
        workspace_isolation:
            tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    }
}
