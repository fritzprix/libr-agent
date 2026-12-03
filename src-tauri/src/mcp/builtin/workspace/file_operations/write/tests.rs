use super::super::super::WorkspaceServer;
use crate::mcp::types::{MCPContent, MCPResult};
use crate::services::secure_file_manager::PARENT_IS_FILE_MARKER;
use crate::session::SessionManager;
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;

fn extract_text(result: &MCPResult) -> String {
    result
        .content
        .as_ref()
        .expect("content expected")
        .iter()
        .filter_map(|item| match item {
            MCPContent::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn handle_write_file_rejects_unknown_mode_and_preserves_existing_file() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "write-file-invalid-mode-test";
    let session_manager =
        SessionManager::new_with_base_dir(temp_dir.path().to_path_buf()).expect("session mgr");
    let server = WorkspaceServer::new(session_id.to_string(), Arc::new(session_manager));
    let workspace_dir = server.get_workspace_dir(session_id);
    let target_file = workspace_dir.join("existing.txt");
    std::fs::write(&target_file, "original content\n").expect("seed existing file");

    let result = server
        .handle_write_file(
            json!({
                "path": "existing.txt",
                "content": "clobbered content\n",
                "mode": "write"
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("handle_write_file should return Ok(MCPResult)");

    assert_eq!(result.is_error, Some(true));
    let text = extract_text(&result);
    assert!(
        text.contains("Invalid mode 'write': must be 'create', 'overwrite', or 'append'"),
        "unexpected error text: {text}"
    );
    assert_eq!(
        std::fs::read_to_string(&target_file).expect("read existing file"),
        "original content\n",
        "existing file must remain unchanged on invalid mode"
    );
}

#[tokio::test]
async fn handle_write_file_rejects_non_string_mode_and_preserves_existing_file() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "write-file-non-string-mode-test";
    let session_manager =
        SessionManager::new_with_base_dir(temp_dir.path().to_path_buf()).expect("session mgr");
    let server = WorkspaceServer::new(session_id.to_string(), Arc::new(session_manager));
    let workspace_dir = server.get_workspace_dir(session_id);
    let target_file = workspace_dir.join("existing.txt");
    std::fs::write(&target_file, "original content\n").expect("seed existing file");

    let result = server
        .handle_write_file(
            json!({
                "path": "existing.txt",
                "content": "clobbered content\n",
                "mode": 42
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("handle_write_file should return Ok(MCPResult)");

    assert_eq!(result.is_error, Some(true));
    let text = extract_text(&result);
    assert!(
        text.contains("Invalid mode '42': must be 'create', 'overwrite', or 'append'"),
        "unexpected error text: {text}"
    );
    assert_eq!(
        std::fs::read_to_string(&target_file).expect("read existing file"),
        "original content\n",
        "existing file must remain unchanged on non-string mode"
    );
}

#[tokio::test]
async fn handle_write_file_under_existing_file_names_the_file_without_permission_hint() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "write-file-parent-is-file-test";
    let session_manager =
        SessionManager::new_with_base_dir(temp_dir.path().to_path_buf()).expect("session mgr");
    let server = WorkspaceServer::new(session_id.to_string(), Arc::new(session_manager));
    let workspace_dir = server.get_workspace_dir(session_id);
    std::fs::write(workspace_dir.join("server.py"), "print()\n").expect("seed file");

    let result = server
        .handle_write_file(
            json!({ "path": "server.py/config.json", "content": "{}" }),
            Some(session_id.to_string()),
        )
        .await
        .expect("handle_write_file should return Ok(MCPResult)");

    assert_eq!(result.is_error, Some(true));
    let text = extract_text(&result);
    assert!(
        text.contains(PARENT_IS_FILE_MARKER),
        "unexpected error text: {text}"
    );
    assert!(
        text.contains("server.py'"),
        "file segment not named: {text}"
    );
    assert!(
        !text.contains("permission"),
        "permission hint shown: {text}"
    );
}
