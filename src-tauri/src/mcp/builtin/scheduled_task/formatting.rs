use crate::entity::scheduled_task::Model as ScheduledTaskModel;
use crate::scheduled::{
    session_callback_display_next_run_at, TASK_CATEGORY_GLOBAL, TASK_CATEGORY_SESSION,
};
use serde_json::{json, Value};

pub fn render_task_line(task: &ScheduledTaskModel) -> String {
    let category = match task.task_category.as_str() {
        TASK_CATEGORY_GLOBAL => "GLOBAL",
        TASK_CATEGORY_SESSION => "SESSION",
        _ => "?",
    };
    format!(
        "- {} | {} | {} | {} | next: {} | assistant: {} | mode: {}",
        category,
        task.id,
        task.name,
        if task.enabled { "enabled" } else { "disabled" },
        format_timestamp(session_callback_display_next_run_at(
            task,
            chrono::Utc::now().timestamp_millis(),
        )),
        task.assistant_id,
        execution_mode_label(task),
    )
}

pub fn render_task_detail(task: &ScheduledTaskModel) -> String {
    let workspace_override = task
        .workspace_override
        .as_deref()
        .unwrap_or("none")
        .to_string();
    let pinned_session = task.session_id.as_deref().unwrap_or("none").to_string();
    let created_by_session = task
        .created_by_session_id
        .as_deref()
        .unwrap_or("none")
        .to_string();

    let category = match task.task_category.as_str() {
        TASK_CATEGORY_GLOBAL => "GLOBAL",
        TASK_CATEGORY_SESSION => "SESSION",
        _ => "UNKNOWN",
    };

    format!(
        "Scheduled task {}\n\n\
Category: {}\n\
Name: {}\n\
Assistant: {}\n\
Enabled: {}\n\
Cron: {}\n\
Timezone: {}\n\
Execution mode: {}\n\
Reset planning state: {}\n\
Next run: {}\n\
Last run: {}\n\
Created by session: {}\n\
Pinned session: {}\n\
Workspace override: {}\n\n\
Message:\n{}",
        task.id,
        category,
        task.name,
        task.assistant_id,
        if task.enabled { "yes" } else { "no" },
        task.cron_expression.as_deref().unwrap_or("(one-shot)"),
        task.schedule_timezone,
        execution_mode_label(task),
        if task.reset_planning_state {
            "yes"
        } else {
            "no"
        },
        format_timestamp(session_callback_display_next_run_at(
            task,
            chrono::Utc::now().timestamp_millis(),
        )),
        format_timestamp(task.last_run_at),
        created_by_session,
        pinned_session,
        workspace_override,
        task.message
    )
}

pub fn task_to_json(task: &ScheduledTaskModel) -> Value {
    json!({
        "id": task.id,
        "name": task.name,
        "taskCategory": task.task_category,
        "cronExpression": task.cron_expression,
        "scheduleTimezone": task.schedule_timezone,
        "assistantId": task.assistant_id,
        "message": task.message,
        "executionMode": execution_mode_label(task),
        "createdBySessionId": task.created_by_session_id,
        "sessionId": task.session_id,
        "workspaceOverride": task.workspace_override,
        "resetPlanningState": task.reset_planning_state,
        "enabled": task.enabled,
        "lastRunAt": task.last_run_at,
        "nextRunAt": task.next_run_at,
        "createdAt": task.created_at,
        "updatedAt": task.updated_at
    })
}

pub fn format_timestamp(timestamp_ms: Option<i64>) -> String {
    let Some(timestamp_ms) = timestamp_ms else {
        return "not scheduled".to_string();
    };

    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(timestamp_ms)
        .map(|value| value.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_else(|| timestamp_ms.to_string())
}

fn execution_mode_label(task: &ScheduledTaskModel) -> &'static str {
    task.execution_mode().as_str()
}

/// Header for `listScheduledTasks` results.
///
/// The list mixes GLOBAL tasks with the calling session's SESSION callbacks,
/// so the header always states the breakdown: the agent can see that session
/// callbacks are in scope even when this session has zero of them (#3417).
pub fn format_list_header(
    total: usize,
    session_count: usize,
    global_count: usize,
    assistant_id: Option<&str>,
    enabled: Option<bool>,
) -> String {
    let breakdown = format!(
        "{} for this session, {} global",
        session_count, global_count
    );
    match (assistant_id, enabled) {
        (Some(assistant_id), Some(enabled)) => format!(
            "Found {} scheduled task(s) for assistant '{}' with enabled={} ({}):",
            total, assistant_id, enabled, breakdown
        ),
        (Some(assistant_id), None) => format!(
            "Found {} scheduled task(s) for assistant '{}' ({}):",
            total, assistant_id, breakdown
        ),
        (None, Some(enabled)) => format!(
            "Found {} scheduled task(s) with enabled={} ({}):",
            total, enabled, breakdown
        ),
        (None, None) => format!("Found {} scheduled task(s) ({}):", total, breakdown),
    }
}

#[cfg(test)]
mod list_header_tests {
    use super::format_list_header;

    #[test]
    fn header_states_zero_session_callbacks_explicitly() {
        assert_eq!(
            format_list_header(3, 0, 3, None, None),
            "Found 3 scheduled task(s) (0 for this session, 3 global):"
        );
    }

    #[test]
    fn header_states_session_and_global_breakdown() {
        assert_eq!(
            format_list_header(4, 1, 3, None, None),
            "Found 4 scheduled task(s) (1 for this session, 3 global):"
        );
    }

    #[test]
    fn header_keeps_filter_context_with_breakdown() {
        assert_eq!(
            format_list_header(2, 1, 1, Some("asst-1"), Some(true)),
            "Found 2 scheduled task(s) for assistant 'asst-1' with enabled=true (1 for this session, 1 global):"
        );
        assert_eq!(
            format_list_header(1, 0, 1, Some("asst-1"), None),
            "Found 1 scheduled task(s) for assistant 'asst-1' (0 for this session, 1 global):"
        );
        assert_eq!(
            format_list_header(2, 2, 0, None, Some(false)),
            "Found 2 scheduled task(s) with enabled=false (2 for this session, 0 global):"
        );
    }
}
