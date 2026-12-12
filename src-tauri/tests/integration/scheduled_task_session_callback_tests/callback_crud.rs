// Create/delete session-callback tests.
//
// Test bodies moved verbatim from the former monolith (#3443).
use super::harness::*;
use crate::common;

#[tokio::test]
async fn create_session_one_shot_callback_pins_session_and_skips_interval_policy() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let scheduled_repo = SqliteScheduledTaskRepository::new(db);

    let session_id = "session-callback-one-shot";
    session_repo
        .upsert_session(&make_session(session_id, "assistant-1"))
        .await
        .expect("session should be persisted");

    let now_ms = chrono::Utc::now().timestamp_millis();
    let governance = ScheduledTaskGovernanceSettings {
        minimum_interval_minutes: 30,
    };

    let created = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Check back soon".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Follow up on this thread".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some(session_id.to_string()),
            session_id: Some(session_id.to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms + 5_000),
        },
        &governance,
    )
    .await
    .expect("one-shot SESSION callback should bypass cron interval policy");

    assert_eq!(created.task_category, TASK_CATEGORY_SESSION);
    assert_eq!(created.session_id.as_deref(), Some(session_id));
    assert!(created.cron_expression.is_none());
    assert_eq!(created.next_run_at, Some(now_ms + 5_000));
}

#[tokio::test]
async fn create_session_callback_requires_session_id() {
    let db = common::setup_test_db_with_migrations().await;
    let scheduled_repo = SqliteScheduledTaskRepository::new(db);
    let now_ms = chrono::Utc::now().timestamp_millis();

    let error = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Missing session".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "noop".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: None,
            session_id: None,
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms + 1_000),
        },
        &ScheduledTaskGovernanceSettings::default(),
    )
    .await
    .expect_err("SESSION tasks without session_id should fail");

    assert!(error.contains("session_id"));
}

#[tokio::test]
async fn global_tasks_still_require_cron_expression() {
    let db = common::setup_test_db_with_migrations().await;
    let scheduled_repo = SqliteScheduledTaskRepository::new(db);

    let error = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Broken global".to_string(),
            task_category: TASK_CATEGORY_GLOBAL.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "noop".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: None,
            session_id: None,
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: None,
        },
        &ScheduledTaskGovernanceSettings::default(),
    )
    .await
    .expect_err("GLOBAL tasks without cron should fail");

    assert!(error.contains("cron_expression"));
}

#[tokio::test]
async fn delete_session_scheduled_tasks_removes_only_session_callbacks() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let scheduled_repo = SqliteScheduledTaskRepository::new(db);

    let session_id = "session-delete-callbacks";
    session_repo
        .upsert_session(&make_session(session_id, "assistant-1"))
        .await
        .expect("session should be persisted");

    let now_ms = chrono::Utc::now().timestamp_millis();
    let governance = ScheduledTaskGovernanceSettings::default();

    let session_task = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Session callback".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Follow up".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some(session_id.to_string()),
            session_id: Some(session_id.to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms + 60_000),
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
            message: "Daily check".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: None,
            session_id: Some(session_id.to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: None,
        },
        &governance,
    )
    .await
    .expect("global task should be created");

    let deleted = ScheduledTaskService::delete_session_scheduled_tasks_for_sessions(
        &scheduled_repo,
        &[session_id.to_string()],
    )
    .await
    .expect("session callback cleanup should succeed");

    assert_eq!(deleted, 1);
    assert!(scheduled_repo
        .get_scheduled_task(&session_task.id)
        .await
        .expect("lookup should succeed")
        .is_none());
    assert!(scheduled_repo
        .get_scheduled_task(&global_task.id)
        .await
        .expect("lookup should succeed")
        .is_some());
}
