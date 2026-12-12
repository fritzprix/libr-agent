// Shared imports and helpers for the workspace_hash_anchor_tests parts.
pub use serde_json::json;
pub use std::sync::Arc;
pub use tauri_mcp_agent_lib::mcp::builtin::workspace::file_operations::utils::format_as_hashlines;
pub use tauri_mcp_agent_lib::mcp::builtin::workspace::tools::file_tools::create_edit_file_input_schema;
pub use tauri_mcp_agent_lib::mcp::builtin::workspace::WorkspaceServer;
pub use tauri_mcp_agent_lib::mcp::types::{MCPContent, MCPResult};
pub use tauri_mcp_agent_lib::session::SessionManager;
pub use tempfile::tempdir;

pub fn extract_text_content(result: &MCPResult) -> String {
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

pub fn build_workspace_server(base_dir: &std::path::Path, session_id: &str) -> WorkspaceServer {
    let session_manager =
        SessionManager::new_with_base_dir(base_dir.to_path_buf()).expect("session manager");
    WorkspaceServer::new(session_id.to_string(), Arc::new(session_manager))
}

pub fn extract_anchor(hashlines: &str, line_index: usize) -> String {
    hashlines
        .lines()
        .nth(line_index)
        .and_then(|line| line.split('|').next())
        .and_then(|prefix| prefix.split(':').nth(1))
        .expect("anchor")
        .to_string()
}

pub fn line_ref(hashlines: &str, line_number: usize) -> String {
    let anchor = extract_anchor(hashlines, line_number - 1);
    format!("{line_number}:{anchor}")
}
