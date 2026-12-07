//! Handler for `scheduled_task__scheduleCallback` (session-scoped one-shot and recurring callbacks).

use serde_json::{json, Value};

use crate::mcp::builtin::error_guidance::{
    hint_headers, invalid_input_error, SuccessHint, ToolGroup,
};
use crate::scheduled::runner::compute_next_run_for_schedule_timezone;
use crate::scheduled::task_input::reject_legacy_scheduled_task_fields;
use crate::scheduled::TASK_CATEGORY_SESSION;
use crate::services::{default_schedule_timezone, CreateScheduledTaskInput, ScheduledTaskService};
use crate::state::get_scheduled_task_repository;

use super::super::formatting::{render_task_detail, task_to_json};
use super::super::ScheduledTaskServer;
use super::args::ScheduleCallbackArgs;
use super::validate::{
    parse_args, parse_execution_mode_for_create, resolve_assistant_id_for_session,
    service_error_result,
};

const SCHEDULE_CALLBACK_NEITHER_ERROR: &str = "Provide exactly one of delaySeconds or cronExpression (you passed neither). One-shot: {\"message\":\"check build\",\"delaySeconds\":600}. Recurring: {\"message\":\"daily report\",\"cronExpression\":\"0 9 * * *\"}";
const SCHEDULE_CALLBACK_BOTH_ERROR: &str = "Provide exactly one of delaySeconds or cronExpression (you passed both). Use delaySeconds for a one-shot delay or cronExpression for a recurring schedule, not both. Example: {\"message\":\"check build\",\"delaySeconds\":600}";

pub async fn handle_schedule_callback(
    server: &ScheduledTaskServer,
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

    let args: ScheduleCallbackArgs = match parse_args(args, "scheduleCallback") {
        Ok(value) => value,
        Err(result) => return Ok(result),
    };

    let session_id = session_id
        .or_else(|| Some(server.session_id.clone()))
        .ok_or_else(|| "scheduleCallback requires an active session context".to_string())?;

    let assistant_id = match resolve_assistant_id_for_session(&session_id).await {
        Ok(assistant_id) => assistant_id,
        Err(result) => return Ok(result),
    };

    let now_ms = chrono::Utc::now().timestamp_millis();
    let schedule_timezone = default_schedule_timezone().to_string();

    let (cron_expression, next_run_at) = match (args.delay_seconds, args.cron_expression) {
        (Some(delay), None) => (None, Some(now_ms + (delay as i64) * 1000)),
        (None, Some(cron)) => {
            let next_run_at =
                compute_next_run_for_schedule_timezone(&cron, now_ms, schedule_timezone.as_str())?
                    .ok_or_else(|| {
                        format!("Invalid cron expression '{}': no future occurrences", cron)
                    })?;
            (Some(cron), Some(next_run_at))
        }
        (Some(_), Some(_)) => {
            return Ok(invalid_input_error(
                SCHEDULE_CALLBACK_BOTH_ERROR,
                ToolGroup::ScheduledTask,
            ));
        }
        (None, None) => {
            return Ok(invalid_input_error(
                SCHEDULE_CALLBACK_NEITHER_ERROR,
                ToolGroup::ScheduledTask,
            ));
        }
    };

    let created = match ScheduledTaskService::create_scheduled_task(
        get_scheduled_task_repository(),
        CreateScheduledTaskInput {
            name: args
                .name
                .unwrap_or_else(|| "Scheduled Callback".to_string()),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression,
            schedule_timezone,
            assistant_id,
            message: args.message,
            execution_mode,
            created_by_session_id: Some(session_id.clone()),
            session_id: Some(session_id),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at,
        },
    )
    .await
    {
        Ok(task) => task,
        Err(error) => return Ok(service_error_result("Schedule Callback", &error)),
    };

    Ok(SuccessHint::new(
        format!(
            "Session callback scheduled (ID: {}).\n\n{}\n\n{} scheduled_task__getScheduledTask(\"{}\") can show details; scheduled_task__deleteScheduledTask(\"{}\") cancels it.",
            created.id,
            render_task_detail(&created),
            hint_headers::TIP,
            created.id,
            created.id
        ),
        vec![format!(
            "scheduled_task__getScheduledTask(\"{}\") can show the callback before scheduling another",
            created.id
        )],
    )
    .to_mcp_result_with_data(Some(json!({
        "task": task_to_json(&created)
    }))))
}

#[cfg(test)]
mod schedule_callback_error_tests {
    use super::{SCHEDULE_CALLBACK_BOTH_ERROR, SCHEDULE_CALLBACK_NEITHER_ERROR};

    #[test]
    fn either_or_errors_say_what_to_pass_with_an_example() {
        for message in [
            SCHEDULE_CALLBACK_NEITHER_ERROR,
            SCHEDULE_CALLBACK_BOTH_ERROR,
        ] {
            assert!(message.contains("exactly one of delaySeconds or cronExpression"));
            assert!(message.contains("\"delaySeconds\":600"));
        }
        assert!(SCHEDULE_CALLBACK_NEITHER_ERROR.contains("cronExpression\":\"0 9 * * *"));
    }
}
