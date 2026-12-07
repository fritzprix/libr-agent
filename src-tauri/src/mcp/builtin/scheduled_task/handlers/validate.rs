//! Shared argument parsing, ownership checks, and validation for `scheduled_task` handlers.

use serde::Deserialize;
use serde_json::Value;

use crate::agent::ExecutionMode;
use crate::mcp::builtin::error_guidance::{
    invalid_input_error, operation_failed_error, permission_denied_error, ToolGroup,
};
use crate::repositories::{AssistantRepository, SessionRepository};
use crate::scheduled::TASK_CATEGORY_SESSION;
use crate::state::{get_assistant_repository, get_session_repository};

pub(super) fn parse_execution_mode_for_create(
    args: &Value,
) -> Result<ExecutionMode, crate::mcp::types::MCPResult> {
    match args.get("executionMode") {
        None => Ok(ExecutionMode::Normal),
        Some(value) => parse_execution_mode_value(value),
    }
}

pub(super) fn parse_execution_mode_for_update(
    args: &Value,
) -> Result<Option<ExecutionMode>, crate::mcp::types::MCPResult> {
    match args.get("executionMode") {
        None => Ok(None),
        Some(value) => parse_execution_mode_value(value).map(Some),
    }
}

fn parse_execution_mode_value(
    value: &Value,
) -> Result<ExecutionMode, crate::mcp::types::MCPResult> {
    let mode = value.as_str().ok_or_else(|| {
        invalid_input_error(
            "executionMode must be one of: normal, yolo, unsafe",
            ToolGroup::ScheduledTask,
        )
    })?;
    mode.parse::<ExecutionMode>()
        .map_err(|error| invalid_input_error(&error, ToolGroup::ScheduledTask))
}

pub(super) fn check_session_ownership(
    task_category: &str,
    task_session_id: Option<&str>,
    server_session_id: &str,
) -> Result<(), crate::mcp::types::MCPResult> {
    if task_category == TASK_CATEGORY_SESSION && task_session_id != Some(server_session_id) {
        Err(permission_denied_error(
            "You can only manage session callbacks for your own session. Use scheduled_task__scheduleCallback or scheduled_task__deleteScheduledTask from the owning session.",
            ToolGroup::ScheduledTask,
        ))
    } else {
        Ok(())
    }
}

pub(super) fn collect_changed_field(changed_fields: &mut Vec<String>, field: &str, changed: bool) {
    if changed {
        changed_fields.push(field.to_string());
    }
}

pub(super) fn parse_args<T>(args: Value, tool_name: &str) -> Result<T, crate::mcp::types::MCPResult>
where
    T: for<'de> Deserialize<'de>,
{
    serde_json::from_value(args).map_err(|error| {
        invalid_input_error(
            &format!("Invalid {tool_name} arguments: {error}"),
            ToolGroup::ScheduledTask,
        )
    })
}

pub(super) async fn validate_assistant_id(
    assistant_id: &str,
) -> Result<(), crate::mcp::types::MCPResult> {
    let exists = get_assistant_repository()
        .get_assistant(assistant_id)
        .await
        .map_err(|error| {
            service_error_result(
                "Validate Assistant",
                &format!("Failed to validate assistant '{}': {}", assistant_id, error),
            )
        })?
        .is_some();

    if exists {
        Ok(())
    } else {
        Err(invalid_input_error(
            &format!("Assistant '{}' not found", assistant_id),
            ToolGroup::ScheduledTask,
        ))
    }
}

/// Resolve the `createScheduledTask` workspace choice (#3264).
///
/// `workspaceOverride` is required and accepts three kinds of value:
/// - an absolute path: the task runs in that folder (returned trimmed;
///   existence checks stay in the async `validate_workspace_override`),
/// - `current` / `.` / `inherit`: the caller's effective workspace path,
/// - `default`: no override; the task runs in the session's default workspace.
///
/// `Ok(None)` means "store no override". `Err` carries a user-facing message.
pub(super) fn resolve_workspace_choice(
    raw: Option<&Value>,
    caller_workspace: Option<&std::path::Path>,
) -> Result<Option<String>, String> {
    const REQUIRED_MESSAGE: &str = "workspaceOverride is required. Provide one of: \
        an absolute path (the task runs in that folder), \
        `current` (also `.` or `inherit`, to run in the calling session's workspace), or \
        `default` (to run in the session's default workspace without an override).";
    let Some(value) = raw else {
        return Err(REQUIRED_MESSAGE.to_string());
    };
    let value = value.as_str().ok_or(REQUIRED_MESSAGE)?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(REQUIRED_MESSAGE.to_string());
    }
    if trimmed.eq_ignore_ascii_case("default") {
        return Ok(None);
    }
    if crate::mcp::builtin::agent::handlers::is_inherit_workspace_override(trimmed) {
        let caller = caller_workspace.ok_or(
            "workspaceOverride `current` requires a calling session with a workspace, but none \
                was provided. Use an absolute path or `default` instead.",
        )?;
        return Ok(Some(caller.to_string_lossy().into_owned()));
    }
    Ok(Some(trimmed.to_string()))
}

pub(super) async fn validate_workspace_override(
    path_str: &str,
) -> Result<(), crate::mcp::types::MCPResult> {
    let path = std::path::PathBuf::from(path_str);
    if !path.is_absolute() {
        return Err(invalid_input_error(
            "Workspace override must be an absolute path",
            ToolGroup::ScheduledTask,
        ));
    }
    if crate::services::agent_service::is_restricted_system_path(&path) {
        return Err(invalid_input_error(
            &format!(
                "Workspace override '{}' points to a restricted system directory",
                path_str
            ),
            ToolGroup::ScheduledTask,
        ));
    }

    let metadata = tokio::fs::metadata(&path).await.map_err(|error| {
        invalid_input_error(
            &format!("Workspace override is not accessible: {}", error),
            ToolGroup::ScheduledTask,
        )
    })?;
    if !metadata.is_dir() {
        return Err(invalid_input_error(
            "Workspace override must point to a directory",
            ToolGroup::ScheduledTask,
        ));
    }

    let _ = tokio::fs::read_dir(&path).await.map_err(|error| {
        invalid_input_error(
            &format!("Workspace override is not readable: {}", error),
            ToolGroup::ScheduledTask,
        )
    })?;

    Ok(())
}

pub(super) async fn resolve_assistant_id_for_session(
    session_id: &str,
) -> Result<String, crate::mcp::types::MCPResult> {
    let session = get_session_repository()
        .get_session(session_id)
        .await
        .map_err(|error| {
            service_error_result(
                "Resolve Session",
                &format!("Failed to load session '{session_id}': {error}"),
            )
        })?
        .ok_or_else(|| {
            invalid_input_error(
                &format!("Session '{session_id}' not found"),
                ToolGroup::ScheduledTask,
            )
        })?;

    let assistant_id =
        crate::agent::extract_assistant_id_from_session(&session).ok_or_else(|| {
            invalid_input_error(
                &format!("Session '{session_id}' has no assistant configuration"),
                ToolGroup::ScheduledTask,
            )
        })?;

    validate_assistant_id(&assistant_id).await?;

    Ok(assistant_id)
}

pub(super) fn service_error_result(operation: &str, error: &str) -> crate::mcp::types::MCPResult {
    if error.contains("Invalid cron expression")
        || error.contains("schedule timezone")
        || error.contains("timezone")
    {
        invalid_input_error(error, ToolGroup::ScheduledTask)
    } else {
        operation_failed_error(
            operation,
            error,
            vec![
                "Use scheduled_task__listScheduledTasks() to inspect the current schedule state"
                    .to_string(),
                "Verify assistantId, cronExpression, and workspaceOverride values".to_string(),
            ],
            ToolGroup::ScheduledTask,
        )
    }
}
