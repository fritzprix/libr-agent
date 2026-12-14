// Runner cleanup and one-shot remaining-count tests.
//
// Test bodies moved verbatim from the former monolith (#3443).
use super::harness::*;
use crate::common;

#[tokio::test]
async fn runner_deletes_completed_one_shot_and_orphaned_session_callbacks() {
    use tauri_mcp_agent_lib::scheduled::runner::{
        delete_orphaned_session_callback, finalize_session_callback_schedule,
    };

    let db = common::setup_test_db_with_migrations().await;
    let scheduled_repo = SqliteScheduledTaskRepository::new(db);

    let now_ms = chrono::Utc::now().timestamp_millis();
    let governance = ScheduledTaskGovernanceSettings::default();

    let one_shot = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "One-shot follow-up".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Check back".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some("session-runner-oneshot".to_string()),
            session_id: Some("session-runner-oneshot".to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms - 1_000),
        },
        &governance,
    )
    .await
    .expect("one-shot should be created");

    finalize_session_callback_schedule(&scheduled_repo, &one_shot, now_ms)
        .await
        .expect("one-shot finalize should delete the row");
    assert!(scheduled_repo
        .get_scheduled_task(&one_shot.id)
        .await
        .expect("lookup should succeed")
        .is_none());

    let orphan = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Orphan callback".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Gone session".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some("missing-session".to_string()),
            session_id: Some("missing-session".to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms - 1_000),
        },
        &governance,
    )
    .await
    .expect("orphan callback should be created");

    delete_orphaned_session_callback(&scheduled_repo, &orphan, "missing-session")
        .await
        .expect("orphan cleanup should delete the row");
    assert!(scheduled_repo
        .get_scheduled_task(&orphan.id)
        .await
        .expect("lookup should succeed")
        .is_none());
}

fn sample_session_task(
    enabled: bool,
    cron_expression: Option<String>,
    next_run_at: Option<i64>,
    updated_at: i64,
) -> ScheduledTaskModel {
    ScheduledTaskModel {
        id: "task-1".to_string(),
        name: "Callback".to_string(),
        task_category: TASK_CATEGORY_SESSION.to_string(),
        cron_expression,
        schedule_timezone: "local".to_string(),
        assistant_id: "assistant-1".to_string(),
        message: "Ping".to_string(),
        execution_mode: "normal".to_string(),
        created_by_session_id: Some("session-1".to_string()),
        session_id: Some("session-1".to_string()),
        workspace_override: None,
        reset_planning_state: false,
        enabled,
        last_run_at: None,
        next_run_at,
        run_claim_run: None,
        run_claim_expires_at: None,
        created_at: 1_000,
        updated_at,
    }
}

#[test]
fn paused_one_shot_remaining_is_frozen_against_updated_at() {
    let task = sample_session_task(false, None, Some(10_000), 4_000);
    assert_eq!(paused_one_shot_remaining_ms(&task), Some(6_000));
    assert_eq!(
        session_callback_display_next_run_at(&task, 20_000),
        Some(26_000)
    );
}

#[test]
fn enabled_one_shot_keeps_absolute_next_run() {
    let task = sample_session_task(true, None, Some(10_000), 4_000);
    assert_eq!(paused_one_shot_remaining_ms(&task), None);
    assert_eq!(
        session_callback_display_next_run_at(&task, 20_000),
        Some(10_000)
    );
}

#[test]
fn recurring_tasks_do_not_use_frozen_remaining() {
    let task = sample_session_task(false, Some("0 9 * * *".to_string()), Some(10_000), 4_000);
    assert_eq!(paused_one_shot_remaining_ms(&task), None);
    assert_eq!(
        session_callback_display_next_run_at(&task, 20_000),
        Some(10_000)
    );
}
