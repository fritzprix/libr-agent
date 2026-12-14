// Session-callback listing filter tests.
//
// Test bodies moved verbatim from the former monolith (#3443).
use super::harness::*;
use crate::common;

#[tokio::test]
async fn list_session_scheduled_tasks_returns_enabled_session_callbacks_only() {
    let db = common::setup_test_db_with_migrations().await;
    let scheduled_repo = SqliteScheduledTaskRepository::new(db);

    let session_id = "session-list-callbacks";
    let now_ms = chrono::Utc::now().timestamp_millis();
    let governance = ScheduledTaskGovernanceSettings::default();

    ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Active callback".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Ping".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some(session_id.to_string()),
            session_id: Some(session_id.to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms + 30_000),
        },
        &governance,
    )
    .await
    .expect("active callback should be created");

    ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Other session callback".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Other".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some("other-session".to_string()),
            session_id: Some("other-session".to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms + 30_000),
        },
        &governance,
    )
    .await
    .expect("other callback should be created");

    let listed = ScheduledTaskService::list_session_scheduled_tasks(&scheduled_repo, session_id)
        .await
        .expect("list should succeed");

    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "Active callback");
}

#[tokio::test]
async fn list_session_scheduled_tasks_includes_paused_and_hides_completed() {
    use tauri_mcp_agent_lib::repositories::UpdateScheduledTaskParams;

    let db = common::setup_test_db_with_migrations().await;
    let scheduled_repo = SqliteScheduledTaskRepository::new(db);

    let session_id = "session-list-paused";
    let now_ms = chrono::Utc::now().timestamp_millis();
    let governance = ScheduledTaskGovernanceSettings::default();

    let paused = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Paused callback".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Hold".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some(session_id.to_string()),
            session_id: Some(session_id.to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms + 45_000),
        },
        &governance,
    )
    .await
    .expect("paused callback should be created");

    ScheduledTaskService::toggle_scheduled_task_with_governance(
        &scheduled_repo,
        &paused.id,
        false,
        &governance,
    )
    .await
    .expect("pause should succeed");

    let completed = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Completed callback".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Done".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some(session_id.to_string()),
            session_id: Some(session_id.to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms + 15_000),
        },
        &governance,
    )
    .await
    .expect("completed callback should be created");

    scheduled_repo
        .update_scheduled_task(
            &completed.id,
            UpdateScheduledTaskParams {
                enabled: Some(false),
                next_run_at: Some(None),
                ..Default::default()
            },
        )
        .await
        .expect("completed callback should be marked finished");

    let listed = ScheduledTaskService::list_session_scheduled_tasks(&scheduled_repo, session_id)
        .await
        .expect("list should succeed");

    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, paused.id);
    assert!(!listed[0].enabled);
}
