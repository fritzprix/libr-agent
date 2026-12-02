//! Deserialized argument structs for `scheduled_task` MCP tools.

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateScheduledTaskArgs {
    pub(super) name: String,
    pub(super) cron_expression: String,
    pub(super) schedule_timezone: Option<String>,
    pub(super) assistant_id: String,
    pub(super) message: String,
    pub(super) workspace_override: Option<String>,
    #[serde(default)]
    pub(super) reset_planning_state: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListScheduledTasksArgs {
    pub(super) assistant_id: Option<String>,
    pub(super) enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskIdArgs {
    pub(super) id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateScheduledTaskArgs {
    pub(super) id: String,
    pub(super) name: Option<String>,
    pub(super) cron_expression: Option<String>,
    pub(super) schedule_timezone: Option<String>,
    pub(super) assistant_id: Option<String>,
    pub(super) message: Option<String>,
    pub(super) workspace_override: Option<String>,
    pub(super) clear_workspace_override: Option<bool>,
    pub(super) reset_planning_state: Option<bool>,
    pub(super) enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToggleScheduledTaskArgs {
    pub(super) id: String,
    pub(super) enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleCallbackArgs {
    pub(super) message: String,
    pub(super) name: Option<String>,
    pub(super) delay_seconds: Option<u64>,
    pub(super) cron_expression: Option<String>,
}
