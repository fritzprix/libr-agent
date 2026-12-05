//! CRUD handlers for `scheduled_task` MCP tools (create, list, get, update, toggle, delete).

use serde_json::{json, Value};

use crate::mcp::builtin::error_guidance::{
    hint_headers, invalid_input_error, not_found_error, SuccessHint, ToolGroup,
};
use crate::repositories::UpdateScheduledTaskParams;
use crate::scheduled::task_input::reject_legacy_scheduled_task_fields;
use crate::scheduled::{TASK_CATEGORY_GLOBAL, TASK_CATEGORY_SESSION};
use crate::services::{default_schedule_timezone, CreateScheduledTaskInput, ScheduledTaskService};
use crate::state::get_scheduled_task_repository;

use super::super::formatting::{
    format_timestamp, render_task_detail, render_task_line, task_to_json,
};
use super::super::ScheduledTaskServer;
use super::args::{
    CreateScheduledTaskArgs, ListScheduledTasksArgs, ScheduledTaskIdArgs, ToggleScheduledTaskArgs,
    UpdateScheduledTaskArgs,
};
use super::validate::{
    check_session_ownership, collect_changed_field, parse_args, parse_execution_mode_for_create,
    parse_execution_mode_for_update, resolve_workspace_choice, service_error_result,
    validate_assistant_id, validate_workspace_override,
};

pub async fn handle_create_scheduled_task(
    _server: &ScheduledTaskServer,
    args: Value,
    session_id: Option<String>,
) -> Result<crate::mcp::types::MCPResult, String> {
    if let Err(result) = reject_legacy_scheduled_task_fields(&args) {
        return Ok(result);
    }

    let execution_mode = match parse_execution_mode_for_create(&args) {
        Ok(mode) => mode,
        Err(result) => return Ok(result),
    };

    // Keep the raw JSON value: the parsed struct cannot distinguish a missing
    // `workspaceOverride` from an explicit null (#3264).
    let workspace_choice_raw = args.get("workspaceOverride").cloned();
    let args: CreateScheduledTaskArgs = match parse_args(args, "createScheduledTask") {
        Ok(value) => value,
        Err(result) => return Ok(result),
    };

    if let Err(result) = validate_assistant_id(&args.assistant_id).await {
        return Ok(result);
    }
    // #3264: workspaceOverride is a required, explicit choice. Resolve it before
    // touching the repository so a missing or ambiguous value never creates a task.
    let needs_caller_workspace = args
        .workspace_override
        .as_deref()
        .map(str::trim)
        .map(crate::mcp::builtin::agent::handlers::is_inherit_workspace_override)
        .unwrap_or(false);
    let caller_workspace = if needs_caller_workspace {
        session_id.as_deref().and_then(|id| {
            crate::session::get_session_manager()
                .ok()
                .map(|manager| manager.get_session_workspace_dir_by_id(id))
        })
    } else {
        None
    };
    let workspace_override = match resolve_workspace_choice(
        workspace_choice_raw.as_ref(),
        caller_workspace.as_deref(),
    ) {
        Ok(choice) => choice,
        Err(message) => return Ok(invalid_input_error(&message, ToolGroup::ScheduledTask)),
    };
    if let Some(workspace_override) = workspace_override.as_deref() {
        if let Err(result) = validate_workspace_override(workspace_override).await {
            return Ok(result);
        }
    }

    let created = match ScheduledTaskService::create_scheduled_task(
        get_scheduled_task_repository(),
        CreateScheduledTaskInput {
            name: args.name,
            task_category: TASK_CATEGORY_GLOBAL.to_string(),
            cron_expression: Some(args.cron_expression),
            schedule_timezone: args
                .schedule_timezone
                .unwrap_or_else(|| default_schedule_timezone().to_string()),
            assistant_id: args.assistant_id,
            message: args.message,
            execution_mode,
            created_by_session_id: session_id,
            session_id: None,
            workspace_override,
            reset_planning_state: args.reset_planning_state.unwrap_or(false),
            next_run_at: None,
        },
    )
    .await
    {
        Ok(task) => task,
        Err(error) => return Ok(service_error_result("Create Scheduled Task", &error)),
    };

    let text = format!(
        "Scheduled task created (ID: {}).\n\n{}\n\n{}\n- scheduled_task__getScheduledTask(\"{}\") — inspect full task\n- scheduled_task__toggleScheduledTask(\"{}\", enabled=false) — pause\n- scheduled_task__updateScheduledTask(\"{}\", ...) — revise schedule or message",
        created.id,
        render_task_detail(&created),
        hint_headers::AVAILABLE_OPERATIONS,
        created.id,
        created.id,
        created.id
    );

    Ok(
        SuccessHint::new(text, vec![]).to_mcp_result_with_data(Some(json!({
            "task": task_to_json(&created)
        }))),
    )
}

pub async fn handle_list_scheduled_tasks(
    server: &ScheduledTaskServer,
    args: Value,
) -> Result<crate::mcp::types::MCPResult, String> {
    let args: ListScheduledTasksArgs = match parse_args(args, "listScheduledTasks") {
        Ok(value) => value,
        Err(result) => return Ok(result),
    };

    if let Some(assistant_id) = args.assistant_id.as_deref() {
        if let Err(result) = validate_assistant_id(assistant_id).await {
            return Ok(result);
        }
    }

    let mut tasks = match ScheduledTaskService::list_scheduled_tasks(
        get_scheduled_task_repository(),
        args.assistant_id.as_deref(),
    )
    .await
    {
        Ok(tasks) => tasks,
        Err(error) => return Ok(service_error_result("List Scheduled Tasks", &error)),
    };

    // Filter out session tasks belonging to other sessions
    tasks.retain(|task| {
        if task.task_category == TASK_CATEGORY_SESSION {
            task.session_id.as_deref() == Some(server.session_id.as_str())
        } else {
            true
        }
    });

    if let Some(enabled) = args.enabled {
        tasks.retain(|task| task.enabled == enabled);
    }

    let header = match (args.assistant_id.as_deref(), args.enabled) {
        (Some(assistant_id), Some(enabled)) => format!(
            "Found {} scheduled task(s) for assistant '{}' with enabled={}:",
            tasks.len(),
            assistant_id,
            enabled
        ),
        (Some(assistant_id), None) => format!(
            "Found {} scheduled task(s) for assistant '{}':",
            tasks.len(),
            assistant_id
        ),
        (None, Some(enabled)) => format!(
            "Found {} scheduled task(s) with enabled={}:",
            tasks.len(),
            enabled
        ),
        (None, None) => format!("Found {} scheduled task(s):", tasks.len()),
    };

    let body = if tasks.is_empty() {
        "No scheduled tasks matched the filter.".to_string()
    } else {
        tasks
            .iter()
            .map(render_task_line)
            .collect::<Vec<_>>()
            .join("\n")
    };

    Ok(SuccessHint::new(
        format!(
            "{header}\n\n{body}\n\n{} scheduled_task__getScheduledTask(\"...\") can show full detail before updating or deleting.",
            hint_headers::TIP
        ),
        vec!["scheduled_task__getScheduledTask(\"...\") can show one task in full detail".to_string()],
    )
    .to_mcp_result_with_data(Some(json!({
        "tasks": tasks.iter().map(task_to_json).collect::<Vec<_>>(),
        "total": tasks.len()
    }))))
}

pub async fn handle_get_scheduled_task(
    server: &ScheduledTaskServer,
    args: Value,
) -> Result<crate::mcp::types::MCPResult, String> {
    let args: ScheduledTaskIdArgs = match parse_args(args, "getScheduledTask") {
        Ok(value) => value,
        Err(result) => return Ok(result),
    };

    let task =
        match ScheduledTaskService::get_scheduled_task(get_scheduled_task_repository(), &args.id)
            .await
        {
            Ok(Some(task)) => task,
            Ok(None) => {
                return Ok(not_found_error(
                    "Scheduled task",
                    &args.id,
                    ToolGroup::ScheduledTask,
                ))
            }
            Err(error) => return Ok(service_error_result("Get Scheduled Task", &error)),
        };

    if let Err(result) = check_session_ownership(
        &task.task_category,
        task.session_id.as_deref(),
        server.session_id.as_str(),
    ) {
        return Ok(result);
    }

    let (guidance, success_hints) = match task.task_category.as_str() {
        TASK_CATEGORY_GLOBAL => {
            let guidance = format!(
                "{}\n- scheduled_task__updateScheduledTask(\"{}\", ...) — modify schedule or message\n- scheduled_task__toggleScheduledTask(\"{}\", enabled=false) — pause",
                hint_headers::AVAILABLE_OPERATIONS,
                task.id,
                task.id
            );
            let hints = vec![format!(
                "scheduled_task__updateScheduledTask(\"{}\", ...) can change schedule or message",
                task.id
            )];
            (guidance, hints)
        }
        TASK_CATEGORY_SESSION => {
            let guidance = format!(
                "{}\n- scheduled_task__toggleScheduledTask(\"{}\", enabled=false) — pause\n- scheduled_task__deleteScheduledTask(\"{}\") — cancel",
                hint_headers::AVAILABLE_OPERATIONS,
                task.id,
                task.id
            );
            let hints = vec![format!(
                "scheduled_task__toggleScheduledTask(\"{}\", enabled=false) can pause the session callback, or scheduled_task__deleteScheduledTask(\"{}\") can cancel it",
                task.id, task.id
            )];
            (guidance, hints)
        }
        _ => {
            let guidance = format!(
                "{} scheduled_task__getScheduledTask(\"...\") can show full task details.",
                hint_headers::TIP
            );
            let hints = vec![
                "scheduled_task__getScheduledTask(\"...\") can show full task details".to_string(),
            ];
            (guidance, hints)
        }
    };

    Ok(SuccessHint::new(
        format!("{}\n\n{}", render_task_detail(&task), guidance),
        success_hints,
    )
    .to_mcp_result_with_data(Some(json!({
        "task": task_to_json(&task)
    }))))
}

pub async fn handle_update_scheduled_task(
    server: &ScheduledTaskServer,
    args: Value,
) -> Result<crate::mcp::types::MCPResult, String> {
    if let Err(result) = reject_legacy_scheduled_task_fields(&args) {
        return Ok(result);
    }

    let execution_mode_update = match parse_execution_mode_for_update(&args) {
        Ok(value) => value,
        Err(result) => return Ok(result),
    };

    let args: UpdateScheduledTaskArgs = match parse_args(args, "updateScheduledTask") {
        Ok(value) => value,
        Err(result) => return Ok(result),
    };

    let task_id = args.id.clone();
    let existing =
        match ScheduledTaskService::get_scheduled_task(get_scheduled_task_repository(), &task_id)
            .await
        {
            Ok(Some(task)) => task,
            Ok(None) => {
                return Ok(not_found_error(
                    "Scheduled task",
                    &task_id,
                    ToolGroup::ScheduledTask,
                ))
            }
            Err(error) => return Ok(service_error_result("Update Scheduled Task", &error)),
        };

    if let Err(result) = check_session_ownership(
        &existing.task_category,
        existing.session_id.as_deref(),
        server.session_id.as_str(),
    ) {
        return Ok(result);
    }

    if args.clear_workspace_override.unwrap_or(false) && args.workspace_override.is_some() {
        return Ok(invalid_input_error(
            "workspaceOverride and clearWorkspaceOverride=true cannot be used together",
            ToolGroup::ScheduledTask,
        ));
    }

    if let Some(assistant_id) = args.assistant_id.as_deref() {
        if let Err(result) = validate_assistant_id(assistant_id).await {
            return Ok(result);
        }
    }
    if let Some(workspace_override) = args.workspace_override.as_deref() {
        if let Err(result) = validate_workspace_override(workspace_override).await {
            return Ok(result);
        }
    }

    let workspace_override = if args.clear_workspace_override.unwrap_or(false) {
        Some(None)
    } else {
        args.workspace_override.map(Some)
    };

    let mut changed_fields = Vec::new();
    collect_changed_field(&mut changed_fields, "name", args.name.is_some());
    collect_changed_field(
        &mut changed_fields,
        "cronExpression",
        args.cron_expression.is_some(),
    );
    collect_changed_field(
        &mut changed_fields,
        "scheduleTimezone",
        args.schedule_timezone.is_some(),
    );
    collect_changed_field(
        &mut changed_fields,
        "assistantId",
        args.assistant_id.is_some(),
    );
    collect_changed_field(&mut changed_fields, "message", args.message.is_some());
    if execution_mode_update.is_some() {
        changed_fields.push("executionMode".to_string());
    }
    collect_changed_field(
        &mut changed_fields,
        "workspaceOverride",
        workspace_override.is_some(),
    );
    collect_changed_field(
        &mut changed_fields,
        "resetPlanningState",
        args.reset_planning_state.is_some(),
    );
    collect_changed_field(&mut changed_fields, "enabled", args.enabled.is_some());

    if changed_fields.is_empty() {
        return Ok(invalid_input_error(
            "Provide at least one mutable field to update",
            ToolGroup::ScheduledTask,
        ));
    }

    let updated = match ScheduledTaskService::update_scheduled_task(
        get_scheduled_task_repository(),
        &task_id,
        UpdateScheduledTaskParams {
            name: args.name,
            cron_expression: args.cron_expression,
            schedule_timezone: args.schedule_timezone,
            assistant_id: args.assistant_id,
            message: args.message,
            execution_mode: execution_mode_update,
            workspace_override,
            reset_planning_state: args.reset_planning_state,
            enabled: args.enabled,
            next_run_at: None,
        },
    )
    .await
    {
        Ok(task) => task,
        Err(error) if error.contains("not found") => {
            return Ok(not_found_error(
                "Scheduled task",
                &task_id,
                ToolGroup::ScheduledTask,
            ));
        }
        Err(error) => return Ok(service_error_result("Update Scheduled Task", &error)),
    };

    let changed_summary = changed_fields.join(", ");
    Ok(SuccessHint::new(
        format!(
            "Scheduled task updated (ID: {}).\n\nChanged fields: {}\nNext run: {}\nEnabled: {}\n\n{} scheduled_task__getScheduledTask(\"{}\") can confirm the persisted state.",
            updated.id,
            changed_summary,
            format_timestamp(updated.next_run_at),
            updated.enabled,
            hint_headers::TIP,
            updated.id
        ),
        vec![format!(
            "scheduled_task__getScheduledTask(\"{}\") can confirm the persisted schedule",
            updated.id
        )],
    )
    .to_mcp_result_with_data(Some(json!({
        "task": task_to_json(&updated),
        "changedFields": changed_fields
    }))))
}

pub async fn handle_toggle_scheduled_task(
    server: &ScheduledTaskServer,
    args: Value,
) -> Result<crate::mcp::types::MCPResult, String> {
    let args: ToggleScheduledTaskArgs = match parse_args(args, "toggleScheduledTask") {
        Ok(value) => value,
        Err(result) => return Ok(result),
    };

    let task_id = args.id.clone();
    let existing =
        match ScheduledTaskService::get_scheduled_task(get_scheduled_task_repository(), &task_id)
            .await
        {
            Ok(Some(task)) => task,
            Ok(None) => {
                return Ok(not_found_error(
                    "Scheduled task",
                    &task_id,
                    ToolGroup::ScheduledTask,
                ))
            }
            Err(error) => return Ok(service_error_result("Toggle Scheduled Task", &error)),
        };

    if let Err(result) = check_session_ownership(
        &existing.task_category,
        existing.session_id.as_deref(),
        server.session_id.as_str(),
    ) {
        return Ok(result);
    }

    let updated = match ScheduledTaskService::toggle_scheduled_task(
        get_scheduled_task_repository(),
        &task_id,
        args.enabled,
    )
    .await
    {
        Ok(task) => task,
        Err(error) if error.contains("not found") => {
            return Ok(not_found_error(
                "Scheduled task",
                &task_id,
                ToolGroup::ScheduledTask,
            ));
        }
        Err(error) => return Ok(service_error_result("Toggle Scheduled Task", &error)),
    };

    let state_text = if updated.enabled {
        "enabled"
    } else {
        "disabled"
    };
    Ok(SuccessHint::new(
        format!(
            "Scheduled task {} (ID: {}) is now {}.\nNext run: {}\n\n{} scheduled_task__getScheduledTask(\"{}\") can show the full schedule state.",
            updated.name,
            updated.id,
            state_text,
            format_timestamp(updated.next_run_at),
            hint_headers::TIP,
            updated.id
        ),
        vec![format!(
            "scheduled_task__getScheduledTask(\"{}\") can show the full task state",
            updated.id
        )],
    )
    .to_mcp_result_with_data(Some(json!({
        "task": task_to_json(&updated)
    }))))
}

pub async fn handle_delete_scheduled_task(
    server: &ScheduledTaskServer,
    args: Value,
) -> Result<crate::mcp::types::MCPResult, String> {
    let args: ScheduledTaskIdArgs = match parse_args(args, "deleteScheduledTask") {
        Ok(value) => value,
        Err(result) => return Ok(result),
    };

    let existing =
        match ScheduledTaskService::get_scheduled_task(get_scheduled_task_repository(), &args.id)
            .await
        {
            Ok(Some(task)) => task,
            Ok(None) => {
                return Ok(not_found_error(
                    "Scheduled task",
                    &args.id,
                    ToolGroup::ScheduledTask,
                ))
            }
            Err(error) => return Ok(service_error_result("Delete Scheduled Task", &error)),
        };

    if let Err(result) = check_session_ownership(
        &existing.task_category,
        existing.session_id.as_deref(),
        server.session_id.as_str(),
    ) {
        return Ok(result);
    }

    if let Err(error) =
        ScheduledTaskService::delete_scheduled_task(get_scheduled_task_repository(), &args.id).await
    {
        return Ok(service_error_result("Delete Scheduled Task", &error));
    }

    Ok(SuccessHint::new(
        format!(
            "Scheduled task deleted (ID: {}).\n\nDeleted task summary:\n{}\n\n{} scheduled_task__listScheduledTasks() can verify the remaining schedule set.",
            existing.id,
            render_task_line(&existing),
            hint_headers::TIP
        ),
        vec!["scheduled_task__listScheduledTasks() can verify the remaining schedule set".to_string()],
    )
    .to_mcp_result_with_data(Some(json!({
        "deletedTask": task_to_json(&existing)
    }))))
}
