mod path_alloc;
mod preview;
mod response;
#[cfg(test)]
mod tests;

use super::super::WorkspaceServer;
use crate::mcp::builtin::error_guidance::{
    guided_error, missing_param_error, ErrorCategory, ToolGroup,
};
use crate::mcp::builtin::workspace::edit_mode::PRIMARY_EDIT_TOOL;
use crate::mcp::types::MCPResult;
use crate::services::SecureFileManager;
use path_alloc::allocate_unique_create_path;
use preview::read_back_append_preview;
use response::{format_write_error, format_write_success, WriteSuccessContext};
use serde_json::Value;

const MAX_PREVIEW_DISPLAY_LINES: usize = 100;
const MAX_PREVIEW_DISPLAY_BYTES: usize = 51200; // 50KB

struct ValidatedWriteParams<'a> {
    path_str: &'a str,
    content: &'a str,
    mode: &'a str,
}

fn validate_write_params<'a>(args: &'a Value) -> Result<ValidatedWriteParams<'a>, MCPResult> {
    // 1. Path parameter existence and non-empty check
    let path_str = match args.get("path").and_then(|v| v.as_str()) {
        Some(path) if !path.trim().is_empty() => path.trim(),
        Some(_) => {
            return Err(guided_error(
                ErrorCategory::InvalidInput,
                "Path parameter cannot be empty",
                ToolGroup::Workspace,
            )
            .guidance(vec![
                "Provide a file path (relative paths resolve from the workspace)".to_string(),
                "Examples: {\"path\": \"src/main.rs\"} or {\"path\": \"/tmp/file.txt\"}"
                    .to_string(),
                "Use workspace__listDirectory('.') to explore available paths".to_string(),
            ])
            .to_mcp_result());
        }
        None => {
            return Err(missing_param_error("path", ToolGroup::Workspace));
        }
    };

    // 2. Path traversal validation
    if crate::mcp::builtin::utils::has_parent_traversal(path_str) {
        return Err(guided_error(
            ErrorCategory::InvalidInput,
            "Path traversal patterns (..) are not allowed",
            ToolGroup::Workspace,
        )
        .guidance(vec![
            "Use a normal file path without '..' traversal segments".to_string(),
            "Example: 'src/main.rs' instead of '../src/main.rs'".to_string(),
            "Use workspace__listDirectory to explore available paths".to_string(),
        ])
        .to_mcp_result());
    }

    // 3. Content parameter validation
    let content = match args.get("content").and_then(|v| v.as_str()) {
        Some(content) => content,
        None => {
            return Err(missing_param_error("content", ToolGroup::Workspace));
        }
    };

    // 4. Determine write mode (defaults to 'create')
    let mode = match args.get("mode") {
        None | Some(Value::Null) => "create",
        Some(Value::String(m)) if matches!(m.as_str(), "create" | "overwrite" | "append") => {
            m.as_str()
        }
        Some(other) => {
            let invalid_mode = other
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| other.to_string());
            return Err(guided_error(
                ErrorCategory::InvalidInput,
                format!(
                    "Invalid mode '{}': must be 'create', 'overwrite', or 'append'",
                    invalid_mode
                ),
                ToolGroup::Workspace,
            )
            .guidance(vec![
                "Use \"mode\": \"create\" (or omit mode) to create a new file without overwriting existing files".to_string(),
                "Use \"mode\": \"overwrite\" to replace an existing file's entire contents".to_string(),
                "Use \"mode\": \"append\" to append content to the end of an existing file".to_string(),
            ])
            .to_mcp_result());
        }
    };

    Ok(ValidatedWriteParams {
        path_str,
        content,
        mode,
    })
}

impl WorkspaceServer {
    pub async fn handle_write_file(
        &self,
        args: Value,
        session_id: Option<String>,
    ) -> Result<MCPResult, String> {
        // Phase 1: Validate parameters
        let ValidatedWriteParams {
            path_str,
            content,
            mode,
        } = match validate_write_params(&args) {
            Ok(params) => params,
            Err(err_result) => return Ok(err_result),
        };

        // Phase 2: Validate path security and sync attached container
        let target_session_id = session_id
            .clone()
            .unwrap_or_else(|| self.session_id.clone());
        let safe_path = match self
            .validate_write_path_with_teamwork_access(path_str, Some(target_session_id.clone()))
            .await
        {
            Ok(path) => path,
            Err(e) => {
                return Ok(guided_error(
                    ErrorCategory::PermissionDenied,
                    format!("Path validation failed: {}", e),
                    ToolGroup::Workspace,
                )
                .guidance(
                    self.path_failure_guidance(
                        &e,
                        path_str,
                        &target_session_id,
                        vec![
                            "Verify the target path is not a protected location".to_string(),
                            "Use workspace__listDirectory to see available paths".to_string(),
                        ],
                    )
                    .await,
                )
                .to_mcp_result());
            }
        };

        if let Err(sync_error) = self
            .sync_attach_before_host_read(&safe_path, Some(target_session_id.as_str()))
            .await
        {
            return Ok(guided_error(
                ErrorCategory::OperationFailed,
                format!("Failed to sync attached container file before write: {sync_error}"),
                ToolGroup::Workspace,
            )
            .guidance(vec![
                "Verify the Harbor/Docker container is still running".to_string(),
                "Retry writeFile after confirming docker exec works".to_string(),
            ])
            .to_mcp_result());
        }

        // Phase 3: Resolve target path (auto-suffix for mode=create on existing path)
        let requested_path_str = path_str.to_string();
        let requested_path_existed = safe_path.exists();
        let mut unique_create = if mode == "create" {
            match allocate_unique_create_path(path_str, &safe_path) {
                Ok(unique) => Some(unique),
                Err(e) => {
                    return Ok(guided_error(
                        ErrorCategory::DuplicateResource,
                        e,
                        ToolGroup::Workspace,
                    )
                    .guidance(vec![
                        format!(
                            "Choose a different path, or set \"mode\": \"overwrite\" to replace \"{}\".",
                            path_str
                        ),
                        format!(
                            "Use workspace__listDirectory on the parent of \"{}\" to see existing names.",
                            path_str
                        ),
                        format!(
                            "Use {} for targeted edits to \"{}\" instead of rewriting the whole file.",
                            PRIMARY_EDIT_TOOL, path_str
                        ),
                    ])
                    .to_mcp_result());
                }
            }
        } else {
            None
        };

        let path_adjusted = unique_create.as_ref().is_some_and(|u| u.path_adjusted);
        let create_suffix = unique_create.as_ref().and_then(|u| u.suffix);
        let write_display_path = unique_create
            .as_ref()
            .map(|u| u.display_path.clone())
            .unwrap_or_else(|| requested_path_str.clone());

        // When path was adjusted, re-validate the sibling path for write security.
        let write_safe_path = if path_adjusted {
            match self
                .validate_write_path_with_teamwork_access(
                    &write_display_path,
                    Some(target_session_id.clone()),
                )
                .await
            {
                Ok(path) => path,
                Err(e) => {
                    return Ok(guided_error(
                        ErrorCategory::PermissionDenied,
                        format!("Adjusted path validation failed: {}", e),
                        ToolGroup::Workspace,
                    )
                    .guidance(vec![
                        format!(
                            "Could not write to auto-allocated path \"{}\". Choose a different path explicitly.",
                            write_display_path
                        ),
                        "Verify the target path is not a protected location".to_string(),
                    ])
                    .to_mcp_result());
                }
            }
        } else if let Some(unique) = unique_create.take() {
            unique.safe_path
        } else {
            safe_path.clone()
        };

        // Phase 4: Read previous contents for overwrite diff and perform write/append
        let file_exists_at_write_path = write_safe_path.exists();
        let mut old_content = String::new();

        if file_exists_at_write_path && mode == "overwrite" {
            match tokio::fs::read_to_string(&write_safe_path).await {
                Ok(c) => old_content = c,
                Err(e) => {
                    let error_msg = if e.kind() == std::io::ErrorKind::InvalidData {
                        "Failed to read file: Content appears to be binary or contains invalid UTF-8 characters. Please use a specialized tool for binary files.".to_string()
                    } else {
                        e.to_string()
                    };

                    return Ok(guided_error(
                        ErrorCategory::OperationFailed,
                        &error_msg,
                        ToolGroup::Workspace,
                    )
                    .guidance(vec![
                        "File exists but could not be read".to_string(),
                        "Check file permissions".to_string(),
                    ])
                    .to_mcp_result());
                }
            }
        }

        let file_manager =
            SecureFileManager::new_with_base_dir(self.get_workspace_dir(&target_session_id));
        let safe_path_str = write_safe_path.to_string_lossy().to_string();

        let result = if mode == "append" {
            file_manager
                .append_file_string(&safe_path_str, content)
                .await
        } else {
            file_manager
                .write_file_string(&safe_path_str, content)
                .await
        };

        // Phase 5: Post-write sync, optional append read-back, and response formatting
        match result {
            Ok(()) => {
                if let Err(sync_error) = self
                    .sync_attach_after_host_write(&write_safe_path, Some(&target_session_id))
                    .await
                {
                    return Ok(guided_error(
                        ErrorCategory::OperationFailed,
                        format!(
                            "File was written to staging but failed to sync into the attached container: {sync_error}"
                        ),
                        ToolGroup::Workspace,
                    )
                    .guidance(vec![
                        "Verify the Harbor/Docker container is still running".to_string(),
                        "Retry writeFile after confirming docker exec works".to_string(),
                    ])
                    .to_mcp_result());
                }

                self.invalidate_context_cache().await;

                let append_preview = if mode == "append" {
                    let preview_path = write_safe_path.clone();
                    match tokio::task::spawn_blocking(move || {
                        read_back_append_preview(
                            &preview_path,
                            MAX_PREVIEW_DISPLAY_LINES,
                            MAX_PREVIEW_DISPLAY_BYTES,
                        )
                    })
                    .await
                    {
                        Ok(Ok(preview)) => Some(preview),
                        Ok(Err(error)) => {
                            return Ok(guided_error(
                                ErrorCategory::OperationFailed,
                                format!("File was updated but could not be read back: {}", error),
                                ToolGroup::Workspace,
                            )
                            .guidance(vec![
                                format!(
                                    "Use workspace__readFile(\"{}\") to inspect the current file state",
                                    write_display_path
                                ),
                                "Check file permissions if the follow-up read unexpectedly failed"
                                    .to_string(),
                            ])
                            .to_mcp_result());
                        }
                        Err(join_error) => return Err(join_error.to_string()),
                    }
                } else {
                    None
                };

                Ok(format_write_success(WriteSuccessContext {
                    mode,
                    content,
                    old_content: &old_content,
                    requested_path_str: &requested_path_str,
                    requested_path_existed,
                    write_display_path: &write_display_path,
                    write_safe_path: &write_safe_path,
                    path_adjusted,
                    create_suffix,
                    file_exists_at_write_path,
                    append_preview: append_preview.as_ref(),
                    max_display_lines: MAX_PREVIEW_DISPLAY_LINES,
                    max_display_bytes: MAX_PREVIEW_DISPLAY_BYTES,
                }))
            }
            Err(e) => Ok(format_write_error(&write_display_path, e)),
        }
    }
}
