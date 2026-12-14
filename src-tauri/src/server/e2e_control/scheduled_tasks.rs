//! Scheduled-task hooks for the UI snapshot runner (#3372).
//!
//! The History scheduled-session marker only renders for a `GLOBAL` task row
//! whose `session_id` is set, and no product surface creates one: the Tauri
//! create command always writes `session_id: None`, a task row only gains a
//! `session_id` after its first cron run, and session cleanup deletes only
//! `SESSION` tasks. These two debug-only routes let the CI runner create a
//! task bound to the screen's session and remove it again:
//!
//! - `POST /api/e2e-control/scheduled-tasks` `{sessionId, assistantId, name}`
//!   creates a `GLOBAL` task with `session_id` set and a next-January-1 cron
//!   (it can never fire during a screen), and replies `{id}`.
//! - `DELETE /api/e2e-control/scheduled-tasks/:id` removes it again, because
//!   deleting the session does not remove a `GLOBAL` task row.
//!
//! The whole control plane is gated behind `#[cfg(debug_assertions)]` by
//! `server/mod.rs` and every route sits behind the capability guard like the
//! others.

use std::convert::Infallible;

use serde::Deserialize;
use warp::http::StatusCode;

use crate::agent::ExecutionMode;
use crate::scheduled::{SCHEDULE_TIMEZONE_UTC, TASK_CATEGORY_GLOBAL};
use crate::services::{CreateScheduledTaskInput, ScheduledTaskService};

use super::handlers::{json_error, json_ok, JsonReply};

/// Cron for the snapshot task: January 1 at 00:00 UTC, five fields (the
/// service normalizes them). The next occurrence is always far outside a CI
/// run, so the scheduler cannot fire the task while a screen is captured.
const SNAPSHOT_TASK_CRON: &str = "0 0 1 1 *";

/// Message of the snapshot task. The task never runs; the text only explains
/// the row to whoever inspects a leftover debug database.
const SNAPSHOT_TASK_MESSAGE: &str = "UI snapshot scheduled-session marker (never runs)";

/// Body for `POST /api/e2e-control/scheduled-tasks`: all three fields are
/// required and non-blank.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskBody {
    pub session_id: Option<String>,
    pub assistant_id: Option<String>,
    pub name: Option<String>,
}

/// Validated create inputs. Extracted as a pure function so the body check is
/// covered by unit tests (same pattern as `plan_picker_override`).
#[derive(Debug, PartialEq, Eq)]
pub struct ScheduledTaskPlan {
    pub session_id: String,
    pub assistant_id: String,
    pub name: String,
}

fn required_field(value: Option<&String>, label: &str) -> Result<String, (StatusCode, String)> {
    match value
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
    {
        Some(trimmed) => Ok(trimmed.to_string()),
        None => Err((
            StatusCode::BAD_REQUEST,
            format!("scheduled-tasks requires a non-empty {label}"),
        )),
    }
}

/// Decide the create from the request body: `sessionId`, `assistantId`, and
/// `name` must all be present and non-blank.
pub fn plan_scheduled_task_create(
    body: &ScheduledTaskBody,
) -> Result<ScheduledTaskPlan, (StatusCode, String)> {
    Ok(ScheduledTaskPlan {
        session_id: required_field(body.session_id.as_ref(), "sessionId")?,
        assistant_id: required_field(body.assistant_id.as_ref(), "assistantId")?,
        name: required_field(body.name.as_ref(), "name")?,
    })
}

/// `POST /api/e2e-control/scheduled-tasks`: create the snapshot task bound to
/// the body's session. Replies `{id}`.
pub(crate) async fn handle_scheduled_task_create(
    body: ScheduledTaskBody,
) -> Result<JsonReply, Infallible> {
    let plan = match plan_scheduled_task_create(&body) {
        Ok(plan) => plan,
        Err((status, message)) => return Ok(json_error(status, message)),
    };
    let repo = crate::state::get_scheduled_task_repository();
    match ScheduledTaskService::create_scheduled_task(
        repo,
        CreateScheduledTaskInput {
            name: plan.name,
            task_category: TASK_CATEGORY_GLOBAL.to_string(),
            cron_expression: Some(SNAPSHOT_TASK_CRON.to_string()),
            schedule_timezone: SCHEDULE_TIMEZONE_UTC.to_string(),
            assistant_id: plan.assistant_id,
            message: SNAPSHOT_TASK_MESSAGE.to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: None,
            session_id: Some(plan.session_id),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: None,
        },
    )
    .await
    {
        Ok(task) => Ok(json_ok(&serde_json::json!({ "id": task.id }))),
        Err(error) => Ok(json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("create scheduled task failed: {error}"),
        )),
    }
}

/// `DELETE /api/e2e-control/scheduled-tasks/:id`: remove the task again. The
/// runner needs this route because session cleanup only deletes `SESSION`
/// tasks; a leftover `GLOBAL` row would leak into later screens. Deleting an
/// already-gone id succeeds (the repository delete is idempotent).
pub(crate) async fn handle_scheduled_task_delete(id: String) -> Result<JsonReply, Infallible> {
    let repo = crate::state::get_scheduled_task_repository();
    match ScheduledTaskService::delete_scheduled_task(repo, &id).await {
        Ok(()) => Ok(json_ok(&serde_json::json!({ "ok": true }))),
        Err(error) => Ok(json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("delete scheduled task failed: {error}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(
        session_id: Option<&str>,
        assistant_id: Option<&str>,
        name: Option<&str>,
    ) -> ScheduledTaskBody {
        ScheduledTaskBody {
            session_id: session_id.map(str::to_string),
            assistant_id: assistant_id.map(str::to_string),
            name: name.map(str::to_string),
        }
    }

    #[test]
    fn create_plan_accepts_a_complete_body() {
        let plan =
            plan_scheduled_task_create(&body(Some("s1"), Some("a1"), Some("nightly"))).unwrap();
        assert_eq!(
            plan,
            ScheduledTaskPlan {
                session_id: "s1".to_string(),
                assistant_id: "a1".to_string(),
                name: "nightly".to_string(),
            }
        );
    }

    #[test]
    fn create_plan_trims_surrounding_whitespace() {
        let plan =
            plan_scheduled_task_create(&body(Some(" s1 "), Some("a1"), Some(" nightly "))).unwrap();
        assert_eq!(plan.session_id, "s1");
        assert_eq!(plan.name, "nightly");
    }

    #[test]
    fn create_plan_rejects_missing_or_blank_fields() {
        for missing in [
            body(None, Some("a1"), Some("nightly")),
            body(Some("  "), Some("a1"), Some("nightly")),
            body(Some("s1"), None, Some("nightly")),
            body(Some("s1"), Some(""), Some("nightly")),
            body(Some("s1"), Some("a1"), None),
            body(Some("s1"), Some("a1"), Some(" ")),
        ] {
            let (status, _) = plan_scheduled_task_create(&missing).unwrap_err();
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }
}
