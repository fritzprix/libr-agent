// Enable/disable/pause semantics and guard tests.
//
// Test bodies moved verbatim from the former monolith (#3443).
use super::harness::*;
use crate::common;

#[tokio::test]
async fn toggle_session_one_shot_preserves_remaining_and_rejects_completed() {
    use tauri_mcp_agent_lib::repositories::UpdateScheduledTaskParams;

    let db = common::setup_test_db_with_migrations().await;
    let scheduled_repo = SqliteScheduledTaskRepository::new(db);
    let now_ms = chrono::Utc::now().timestamp_millis();
    let session_id = "session-toggle-one-shot";

    let created = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Follow up".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Check back".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some(session_id.to_string()),
            session_id: Some(session_id.to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms + 60_000),
        },
        &ScheduledTaskGovernanceSettings::default(),
    )
    .await
    .expect("one-shot should be created");

    let paused = ScheduledTaskService::toggle_scheduled_task_with_governance(
        &scheduled_repo,
        &created.id,
        false,
        &ScheduledTaskGovernanceSettings::default(),
    )
    .await
    .expect("pause should succeed");
    assert!(!paused.enabled);
    assert_eq!(paused.next_run_at, created.next_run_at);

    let paused_again = ScheduledTaskService::toggle_scheduled_task_with_governance(
        &scheduled_repo,
        &created.id,
        false,
        &ScheduledTaskGovernanceSettings::default(),
    )
    .await
    .expect("idempotent pause should succeed");
    assert_eq!(paused_again.updated_at, paused.updated_at);
    assert_eq!(paused_again.next_run_at, paused.next_run_at);

    let resumed = ScheduledTaskService::toggle_scheduled_task_with_governance(
        &scheduled_repo,
        &created.id,
        true,
        &ScheduledTaskGovernanceSettings::default(),
    )
    .await
    .expect("resume should succeed");
    assert!(resumed.enabled);
    let expected_remaining = created.next_run_at.unwrap() - paused.updated_at;
    let actual_remaining = resumed.next_run_at.unwrap() - resumed.updated_at;
    assert!(
        (actual_remaining - expected_remaining).abs() < 2_000,
        "remaining {actual_remaining} should match paused remaining {expected_remaining}"
    );

    scheduled_repo
        .update_scheduled_task(
            &created.id,
            UpdateScheduledTaskParams {
                enabled: Some(false),
                next_run_at: Some(None),
                ..Default::default()
            },
        )
        .await
        .expect("mark completed");

    let error = ScheduledTaskService::toggle_scheduled_task_with_governance(
        &scheduled_repo,
        &created.id,
        true,
        &ScheduledTaskGovernanceSettings::default(),
    )
    .await
    .expect_err("completed one-shot should not resume");
    assert!(error.contains("completed"));
}

#[tokio::test]
async fn toggle_session_recurring_recomputes_next_run_on_enable() {
    let db = common::setup_test_db_with_migrations().await;
    let scheduled_repo = SqliteScheduledTaskRepository::new(db);
    let session_id = "session-toggle-recurring";

    let created = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Hourly ping".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: Some("0 * * * *".to_string()),
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Hourly".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some(session_id.to_string()),
            session_id: Some(session_id.to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: None,
        },
        &ScheduledTaskGovernanceSettings::default(),
    )
    .await
    .expect("recurring session callback should be created");

    let paused = ScheduledTaskService::toggle_session_scheduled_task_with_governance(
        &scheduled_repo,
        session_id,
        &created.id,
        false,
        &ScheduledTaskGovernanceSettings::default(),
    )
    .await
    .expect("pause should succeed");
    assert!(!paused.enabled);

    let resumed = ScheduledTaskService::toggle_session_scheduled_task_with_governance(
        &scheduled_repo,
        session_id,
        &created.id,
        true,
        &ScheduledTaskGovernanceSettings::default(),
    )
    .await
    .expect("resume should succeed");
    assert!(resumed.enabled);
    assert!(resumed.next_run_at.is_some());
}

#[tokio::test]
async fn toggle_session_scheduled_task_rejects_other_sessions_and_global_tasks() {
    let db = common::setup_test_db_with_migrations().await;
    let scheduled_repo = SqliteScheduledTaskRepository::new(db);
    let now_ms = chrono::Utc::now().timestamp_millis();
    let governance = ScheduledTaskGovernanceSettings::default();

    let session_task = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Session A callback".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "A".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some("session-a".to_string()),
            session_id: Some("session-a".to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms + 30_000),
        },
        &governance,
    )
    .await
    .expect("session callback should be created");

    let global_task = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Global recurring".to_string(),
            task_category: TASK_CATEGORY_GLOBAL.to_string(),
            cron_expression: Some("0 9 * * *".to_string()),
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Daily".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: None,
            session_id: None,
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: None,
        },
        &governance,
    )
    .await
    .expect("global task should be created");

    let foreign_error = ScheduledTaskService::toggle_session_scheduled_task_with_governance(
        &scheduled_repo,
        "session-b",
        &session_task.id,
        false,
        &governance,
    )
    .await
    .expect_err("foreign session should be rejected");
    assert!(foreign_error.contains("does not belong"));

    let global_error = ScheduledTaskService::toggle_session_scheduled_task_with_governance(
        &scheduled_repo,
        "session-a",
        &global_task.id,
        false,
        &governance,
    )
    .await
    .expect_err("global task should be rejected");
    assert!(global_error.contains("Only session callbacks"));
}
