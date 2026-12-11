use crate::mcp::builtin::tool_description::tool_description;
use crate::mcp::utils::schema_builder::*;
use crate::mcp::MCPTool;

const EXECUTION_MODE_PARAM_DESC: &str = "Tool approval mode when the task fires. \
normal: require user approval for sensitive tools. \
yolo: auto-approve standard tools (still subject to workspace/shell policy). \
unsafe: auto-approve hard-approval tools too — use only for trusted automation. \
Defaults to normal.";

fn execution_mode_workflow_steps() -> [&'static str; 2] {
    [
        "Choose executionMode: normal (default) for routine schedules; yolo only when unattended standard-tool runs are acceptable; unsafe only when hard-approval tools must run without a human present.",
        "Unsafe does not bypass workspace shell policy blocks — it only skips approval prompts.",
    ]
}

pub fn all_tools() -> Vec<MCPTool> {
    vec![
        schedule_callback_tool(),
        create_scheduled_task_tool(),
        list_scheduled_tasks_tool(),
        get_scheduled_task_tool(),
        update_scheduled_task_tool(),
        toggle_scheduled_task_tool(),
        delete_scheduled_task_tool(),
    ]
}

fn schedule_callback_tool() -> MCPTool {
    MCPTool {
        name: "scheduleCallback".to_string(),
        title: Some("Schedule Session Callback".to_string()),
        description: tool_description(
            "Schedule a one-shot delay or recurring callback for the current session; it runs in this session with its workspace access. Pass EXACTLY ONE of delaySeconds (one-shot) or cronExpression (recurring); a call with neither or both fails.",
            &[],
            &[
                "Provide message text to inject when the callback fires.",
                "Always include message plus exactly one of delaySeconds or cronExpression, e.g. {\"message\":\"check build\",\"delaySeconds\":600} or {\"message\":\"daily report\",\"cronExpression\":\"0 9 * * *\"}.",
                execution_mode_workflow_steps()[0],
                execution_mode_workflow_steps()[1],
            ],
            &[],
        )
            .to_string(),
        input_schema: object_prop(
            vec![
                (
                    "message".to_string(),
                    string_prop(
                        Some(1),
                        Some(8000),
                        Some("Message to inject when the callback fires."),
                    ),
                ),
                (
                    "name".to_string(),
                    string_prop(
                        Some(1),
                        Some(120),
                        Some("Optional label shown in schedule lists."),
                    ),
                ),
                (
                    "delaySeconds".to_string(),
                    integer_prop(
                        Some(1),
                        Some(86400),
                        Some("One-shot delay in seconds. Required unless cronExpression is given; never send both."),
                    ),
                ),
                (
                    "cronExpression".to_string(),
                    string_prop(
                        Some(1),
                        Some(120),
                        Some("Cron expression for recurring session callbacks. Required unless delaySeconds is given; never send both."),
                    ),
                ),
                (
                    "executionMode".to_string(),
                    enum_prop_optional(
                        vec!["normal", "yolo", "unsafe"],
                        Some(EXECUTION_MODE_PARAM_DESC),
                    ),
                ),
            ],
            vec!["message".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn create_scheduled_task_tool() -> MCPTool {
    MCPTool {
        name: "createScheduledTask".to_string(),
        title: Some("Create Scheduled Task".to_string()),
        description: tool_description(
            "Create a recurring scheduled task that can wake an assistant later. It runs outside the current session, so it does not inherit this session's workspace; workspaceOverride is a required explicit choice: an absolute path runs the task in that folder, `current` (also `.` or `inherit`) runs it in the calling session's workspace, and `default` runs it in the session's default workspace without an override.",
            &["Assistant configuration ID and valid cron expression."],
            &[
                "Set name, cronExpression, and assistantId.",
                execution_mode_workflow_steps()[0],
                execution_mode_workflow_steps()[1],
                "The system returns a task ID for follow-up management.",
            ],
            &[],
        )
        .to_string(),
        input_schema: object_prop(
            vec![
                (
                    "name".to_string(),
                    string_prop(Some(1), Some(120), Some("Human-readable task name.")),
                ),
                (
                    "cronExpression".to_string(),
                    string_prop(
                        Some(1),
                        Some(120),
                        Some("Cron expression that defines when the task should run."),
                    ),
                ),
                (
                    "scheduleTimezone".to_string(),
                    enum_prop_optional(
                        vec!["local", "utc"],
                        Some("Schedule timezone. Defaults to local."),
                    ),
                ),
                (
                    "assistantId".to_string(),
                    string_prop(
                        Some(1),
                        Some(120),
                        Some("Assistant configuration ID to run."),
                    ),
                ),
                (
                    "message".to_string(),
                    string_prop(
                        Some(1),
                        Some(8000),
                        Some("Instruction message sent when the scheduled task fires."),
                    ),
                ),
                (
                    "executionMode".to_string(),
                    enum_prop_optional(
                        vec!["normal", "yolo", "unsafe"],
                        Some(EXECUTION_MODE_PARAM_DESC),
                    ),
                ),
                (
                    "workspaceOverride".to_string(),
                    string_prop(
                        Some(1),
                        Some(4096),
                        Some("Required workspace choice for when the task runs: an absolute path (the task runs in that folder), `current` (also `.` or `inherit`, to run in the calling session's workspace), or `default` (to run in the session's default workspace without an override)."),
                    ),
                ),
                (
                    "resetPlanningState".to_string(),
                    boolean_prop(Some(
                        "When true, clear goal/todo/scratchpad before injecting the task message. Does not wipe chat history. Defaults to false.",
                    )),
                ),
            ],
            vec![
                "name".to_string(),
                "cronExpression".to_string(),
                "assistantId".to_string(),
                "message".to_string(),
                "workspaceOverride".to_string(),
            ],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn list_scheduled_tasks_tool() -> MCPTool {
    MCPTool {
        name: "listScheduledTasks".to_string(),
        title: Some("List Scheduled Tasks".to_string()),
        description: tool_description(
            "List GLOBAL scheduled tasks and the current session's SESSION callbacks, optionally filtered by assistant or enabled state.",
            &[],
            &[
                "Apply assistant or enabled filters when needed.",
                "Paginate if many tasks exist.",
            ],
            &[],
        )
        .to_string(),
        input_schema: object_prop(
            vec![
                (
                    "assistantId".to_string(),
                    string_prop(
                        None,
                        Some(120),
                        Some("Optional assistant configuration ID filter."),
                    ),
                ),
                (
                    "enabled".to_string(),
                    boolean_prop(Some("Optional enabled-state filter.")),
                ),
            ],
            vec![],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn get_scheduled_task_tool() -> MCPTool {
    MCPTool {
        name: "getScheduledTask".to_string(),
        title: Some("Get Scheduled Task".to_string()),
        description: tool_description(
            "Read one scheduled task in detail including message, schedule, and pinned session state.",
            &["Task ID from scheduled_task__createScheduledTask or scheduled_task__listScheduledTasks."],
            &["Pass the exact task ID."],
            &[],
        )
            .to_string(),
        input_schema: object_prop(
            vec![(
                "id".to_string(),
                string_prop_required("Exact scheduled task ID."),
            )],
            vec!["id".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn update_scheduled_task_tool() -> MCPTool {
    MCPTool {
        name: "updateScheduledTask".to_string(),
        title: Some("Update Scheduled Task".to_string()),
        description: tool_description(
            "Update mutable fields on an existing scheduled task.",
            &["Task ID from scheduled_task__listScheduledTasks or scheduled_task__getScheduledTask."],
            &[
                "Pass the task ID and only fields to change.",
                "Confirm schedule impact before saving cron changes.",
                execution_mode_workflow_steps()[0],
            ],
            &[],
        )
            .to_string(),
        input_schema: object_prop(
            vec![
                (
                    "id".to_string(),
                    string_prop_required("Exact scheduled task ID."),
                ),
                (
                    "name".to_string(),
                    string_prop(Some(1), Some(120), Some("New task name.")),
                ),
                (
                    "cronExpression".to_string(),
                    string_prop(
                        Some(1),
                        Some(120),
                        Some("New cron expression. Recomputes the next run."),
                    ),
                ),
                (
                    "scheduleTimezone".to_string(),
                    enum_prop_optional(
                        vec!["local", "utc"],
                        Some("New schedule timezone."),
                    ),
                ),
                (
                    "assistantId".to_string(),
                    string_prop(
                        Some(1),
                        Some(120),
                        Some("New assistant configuration ID."),
                    ),
                ),
                (
                    "message".to_string(),
                    string_prop(
                        Some(1),
                        Some(8000),
                        Some("Replacement message sent when the task fires."),
                    ),
                ),
                (
                    "executionMode".to_string(),
                    enum_prop_optional(
                        vec!["normal", "yolo", "unsafe"],
                        Some(EXECUTION_MODE_PARAM_DESC),
                    ),
                ),
                (
                    "workspaceOverride".to_string(),
                    string_prop(
                        None,
                        Some(4096),
                        Some("New absolute workspace override directory."),
                    ),
                ),
                (
                    "clearWorkspaceOverride".to_string(),
                    boolean_prop(Some("Set true to remove the workspace override.")),
                ),
                (
                    "resetPlanningState".to_string(),
                    boolean_prop(Some(
                        "When true, clear goal/todo/scratchpad before each run. Does not wipe chat history.",
                    )),
                ),
                (
                    "enabled".to_string(),
                    boolean_prop(Some("Updated enabled-state flag.")),
                ),
            ],
            vec!["id".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn toggle_scheduled_task_tool() -> MCPTool {
    MCPTool {
        name: "toggleScheduledTask".to_string(),
        title: Some("Toggle Scheduled Task".to_string()),
        description: tool_description(
            "Enable or disable a scheduled task without changing other fields.",
            &["Task ID from scheduled_task__getScheduledTask."],
            &[
                "Pass the task ID and enabled flag.",
                "Use for safe pause/resume without editing the schedule.",
            ],
            &[],
        )
        .to_string(),
        input_schema: object_prop(
            vec![
                (
                    "id".to_string(),
                    string_prop_required("Exact scheduled task ID."),
                ),
                (
                    "enabled".to_string(),
                    boolean_prop(Some("Target enabled state.")),
                ),
            ],
            vec!["id".to_string(), "enabled".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn delete_scheduled_task_tool() -> MCPTool {
    MCPTool {
        name: "deleteScheduledTask".to_string(),
        title: Some("Delete Scheduled Task".to_string()),
        description: tool_description(
            "Permanently delete a scheduled task.",
            &["Task ID from scheduled_task__getScheduledTask."],
            &[
                "Confirm the schedule with scheduled_task__getScheduledTask if unsure.",
                "Deletion cannot be undone.",
            ],
            &[],
        )
        .to_string(),
        input_schema: object_prop(
            vec![(
                "id".to_string(),
                string_prop_required("Exact scheduled task ID."),
            )],
            vec!["id".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

#[cfg(test)]
mod schedule_callback_schema_tests {
    use super::schedule_callback_tool;

    #[test]
    fn either_or_constraint_is_explicit_in_descriptions() {
        let tool = schedule_callback_tool();
        assert!(tool.description.contains("EXACTLY ONE of delaySeconds"));
        assert!(tool.description.contains("\"delaySeconds\":600"));

        let schema = serde_json::to_value(&tool.input_schema).unwrap();
        let props = &schema["properties"];
        for field in ["delaySeconds", "cronExpression"] {
            let description = props[field]["description"].as_str().unwrap();
            assert!(
                description.contains("never send both"),
                "{field}: {description}"
            );
        }
        // Root oneOf is not accepted by every supported provider; only message is required.
        assert!(schema.get("oneOf").is_none());
        assert_eq!(schema["required"], serde_json::json!(["message"]));
    }

    #[test]
    fn descriptions_state_the_workspace_access_criterion() {
        let callback = schedule_callback_tool();
        assert!(callback.description.contains("with its workspace access"));
        let task = super::create_scheduled_task_tool();
        assert!(task
            .description
            .contains("does not inherit this session's workspace"));
        assert!(task.description.contains("workspaceOverride"));
    }

    #[test]
    fn workspace_override_is_a_required_explicit_choice() {
        let task = super::create_scheduled_task_tool();
        assert!(task
            .description
            .contains("workspaceOverride is a required explicit choice"));

        let schema = serde_json::to_value(&task.input_schema).unwrap();
        assert_eq!(
            schema["required"],
            serde_json::json!([
                "name",
                "cronExpression",
                "assistantId",
                "message",
                "workspaceOverride"
            ]),
        );
        let description = schema["properties"]["workspaceOverride"]["description"]
            .as_str()
            .unwrap();
        for token in ["absolute path", "`current`", "`default`"] {
            assert!(
                description.contains(token),
                "{token} missing: {description}"
            );
        }
    }
}

#[cfg(test)]
mod list_scheduled_tasks_description_tests {
    #[test]
    fn description_states_global_and_session_scope() {
        let tool = super::list_scheduled_tasks_tool();
        // #3417: agents could not tell that the list also covers this
        // session's SESSION callbacks, so the scope must be explicit.
        assert!(tool.description.contains("GLOBAL"));
        assert!(tool.description.contains("SESSION"));
        assert!(tool
            .description
            .contains("current session's SESSION callbacks"));
    }
}
