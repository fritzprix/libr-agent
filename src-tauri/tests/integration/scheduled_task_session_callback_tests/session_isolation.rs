// Cascade cleanup, server isolation, and service-context scope tests.
//
// Test bodies moved verbatim from the former monolith (#3443).
use super::harness::*;
use crate::common;

#[tokio::test]
async fn cascade_cleanup_deletes_callbacks_pinned_to_descendant_sessions() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let scheduled_repo = SqliteScheduledTaskRepository::new(db);

    let parent_id = "parent-session";
    let child_id = "child-session";
    session_repo
        .upsert_session(&make_session(parent_id, "assistant-1"))
        .await
        .expect("parent session should be persisted");

    let mut child = make_session(child_id, "assistant-1");
    child.parent_session_id = Some(parent_id.to_string());
    session_repo
        .upsert_session(&child)
        .await
        .expect("child session should be persisted");

    let now_ms = chrono::Utc::now().timestamp_millis();
    let governance = ScheduledTaskGovernanceSettings::default();

    let child_callback = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Child callback".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Child follow up".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some(child_id.to_string()),
            session_id: Some(child_id.to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms + 60_000),
        },
        &governance,
    )
    .await
    .expect("child callback should be created");

    let deleted = ScheduledTaskService::delete_session_scheduled_tasks_for_sessions(
        &scheduled_repo,
        &[parent_id.to_string(), child_id.to_string()],
    )
    .await
    .expect("cascade cleanup should succeed");

    assert_eq!(deleted, 1);
    assert!(scheduled_repo
        .get_scheduled_task(&child_callback.id)
        .await
        .expect("lookup should succeed")
        .is_none());
}

#[tokio::test]
async fn scheduled_task_server_session_isolation_checks() {
    use tauri_mcp_agent_lib::mcp::builtin::scheduled_task::ScheduledTaskServer;
    use tauri_mcp_agent_lib::mcp::builtin::BuiltinMCPServer;
    use tauri_mcp_agent_lib::repositories::{
        SqliteAssistantRepository, SqliteScheduledTaskRepository, SqliteSessionRepository,
        SqliteSettingsRepository,
    };
    use tauri_mcp_agent_lib::{
        set_assistant_repository, set_scheduled_task_repository, set_session_repository,
        set_settings_repository,
    };

    let db = common::setup_test_db_with_migrations().await;

    // Register global repositories so the MCP handlers can retrieve them
    let session_repo = SqliteSessionRepository::new(db.clone());
    let scheduled_repo = SqliteScheduledTaskRepository::new(db.clone());
    let assistant_repo = SqliteAssistantRepository::new(db.clone());
    let settings_repo = SqliteSettingsRepository::new(db.clone());

    set_session_repository(session_repo.clone());
    set_scheduled_task_repository(SqliteScheduledTaskRepository::new(db.clone()));
    set_assistant_repository(assistant_repo.clone());
    set_settings_repository(settings_repo);

    // Create Session A and Session B
    let session_a_id = "session-a";
    let session_b_id = "session-b";

    session_repo
        .upsert_session(&make_session(session_a_id, "assistant-a"))
        .await
        .expect("session-a should be persisted");
    session_repo
        .upsert_session(&make_session(session_b_id, "assistant-b"))
        .await
        .expect("session-b should be persisted");

    common::seed_test_assistant(&db, "assistant-a", "Assistant A", serde_json::json!({})).await;
    common::seed_test_assistant(&db, "assistant-b", "Assistant B", serde_json::json!({})).await;

    // Create a SESSION task belonging to Session A
    let now_ms = chrono::Utc::now().timestamp_millis();
    let callback_task = ScheduledTaskService::create_scheduled_task(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Session A callback".to_string(),
            task_category: TASK_CATEGORY_SESSION.to_string(),
            cron_expression: None,
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-a".to_string(),
            message: "Session A message".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: Some(session_a_id.to_string()),
            session_id: Some(session_a_id.to_string()),
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(now_ms + 60_000),
        },
    )
    .await
    .expect("callback task for Session A should be created");

    // Initialize the ScheduledTaskServer as Session B
    let server_b =
        ScheduledTaskServer::new(session_b_id.to_string(), std::sync::Arc::new(db.clone()))
            .await
            .expect("server-b should initialize");

    // Test 1: getScheduledTask for Session A's callback by Session B should return permission denied
    let result = server_b
        .call_tool(
            "getScheduledTask",
            serde_json::json!({ "id": callback_task.id }),
            Some(session_b_id.to_string()),
        )
        .await
        .expect("call_tool should succeed");
    assert_eq!(result.is_error, Some(true));
    let error_text = extract_text_content(&result);
    assert!(error_text.contains("Permission denied"));
    assert!(error_text.contains("only manage session callbacks for your own session"));

    // Test 2: updateScheduledTask for Session A's callback by Session B should return permission denied
    let result = server_b
        .call_tool(
            "updateScheduledTask",
            serde_json::json!({ "id": callback_task.id, "name": "Hack" }),
            Some(session_b_id.to_string()),
        )
        .await
        .expect("call_tool should succeed");
    assert_eq!(result.is_error, Some(true));
    let error_text = extract_text_content(&result);
    assert!(error_text.contains("Permission denied"));

    // Test 3: toggleScheduledTask for Session A's callback by Session B should return permission denied
    let result = server_b
        .call_tool(
            "toggleScheduledTask",
            serde_json::json!({ "id": callback_task.id, "enabled": false }),
            Some(session_b_id.to_string()),
        )
        .await
        .expect("call_tool should succeed");
    assert_eq!(result.is_error, Some(true));
    let error_text = extract_text_content(&result);
    assert!(error_text.contains("Permission denied"));

    // Test 4: deleteScheduledTask for Session A's callback by Session B should return permission denied
    let result = server_b
        .call_tool(
            "deleteScheduledTask",
            serde_json::json!({ "id": callback_task.id }),
            Some(session_b_id.to_string()),
        )
        .await
        .expect("call_tool should succeed");
    assert_eq!(result.is_error, Some(true));
    let error_text = extract_text_content(&result);
    assert!(error_text.contains("Permission denied"));

    // Test 5: listScheduledTasks by Session B should NOT return Session A's callback
    let result = server_b
        .call_tool(
            "listScheduledTasks",
            serde_json::json!({}),
            Some(session_b_id.to_string()),
        )
        .await
        .expect("call_tool should succeed");
    assert_ne!(result.is_error, Some(true));
    let tasks_json = result
        .structured_content
        .as_ref()
        .unwrap()
        .get("tasks")
        .unwrap()
        .as_array()
        .unwrap();
    let has_session_a_callback = tasks_json
        .iter()
        .any(|t| t.get("id").unwrap().as_str().unwrap() == callback_task.id);
    assert!(!has_session_a_callback);

    // Test 6: get_service_context() on Session B's server should NOT contain Session A's callback
    let context = server_b.get_service_context(None).await;
    assert!(!context.context_prompt.contains(&callback_task.id));
    assert!(!context.context_prompt.contains("Session A callback"));
}

#[tokio::test]
async fn service_context_excludes_global_tasks_and_reports_idle_without_session_callbacks() {
    use tauri_mcp_agent_lib::mcp::builtin::scheduled_task::ScheduledTaskServer;
    use tauri_mcp_agent_lib::mcp::builtin::BuiltinMCPServer;
    use tauri_mcp_agent_lib::repositories::SqliteScheduledTaskRepository;
    use tauri_mcp_agent_lib::{set_scheduled_task_repository, set_session_repository};

    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let scheduled_repo = SqliteScheduledTaskRepository::new(db.clone());

    set_session_repository(session_repo.clone());
    set_scheduled_task_repository(SqliteScheduledTaskRepository::new(db.clone()));

    let session_id = "session-sc-global-filter";
    session_repo
        .upsert_session(&make_session(session_id, "assistant-1"))
        .await
        .expect("session should be persisted");

    let governance = ScheduledTaskGovernanceSettings::default();
    let global_task = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Nightly wiki mine".to_string(),
            task_category: TASK_CATEGORY_GLOBAL.to_string(),
            cron_expression: Some("0 3 * * *".to_string()),
            schedule_timezone: "local".to_string(),
            assistant_id: "assistant-1".to_string(),
            message: "Mine the wiki".to_string(),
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

    let server = ScheduledTaskServer::new(session_id.to_string(), std::sync::Arc::new(db.clone()))
        .await
        .expect("server should initialize");

    // GLOBAL-only: ambient SC stays empty; has_active_state skips the server.
    assert!(!server.has_active_state().await);
    let idle_context = server.get_service_context(None).await;
    assert!(idle_context.context_prompt.trim().is_empty());
    assert!(!idle_context.context_prompt.contains(&global_task.id));
    assert!(!idle_context.context_prompt.contains("Nightly wiki mine"));

    // On-demand list still surfaces GLOBAL tasks.
    let list_result = server
        .call_tool(
            "listScheduledTasks",
            serde_json::json!({}),
            Some(session_id.to_string()),
        )
        .await
        .expect("listScheduledTasks should succeed");
    assert_ne!(list_result.is_error, Some(true));
    let listed_ids: Vec<&str> = list_result
        .structured_content
        .as_ref()
        .expect("structured content")
        .get("tasks")
        .and_then(|v| v.as_array())
        .expect("tasks array")
        .iter()
        .filter_map(|t| t.get("id").and_then(|id| id.as_str()))
        .collect();
    assert!(listed_ids.contains(&global_task.id.as_str()));

    let now_ms = chrono::Utc::now().timestamp_millis();
    let session_task = ScheduledTaskService::create_scheduled_task_with_governance(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "Session follow-up".to_string(),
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
        &governance,
    )
    .await
    .expect("session callback should be created");

    assert!(server.has_active_state().await);
    let active_context = server.get_service_context(None).await;
    assert!(active_context.context_prompt.contains("## Scheduled Tasks"));
    assert!(active_context.context_prompt.contains(&session_task.id));
    assert!(active_context.context_prompt.contains("Session follow-up"));
    assert!(!active_context.context_prompt.contains(&global_task.id));
    assert!(!active_context.context_prompt.contains("Nightly wiki mine"));

    // Disabled SESSION callbacks must not keep ambient SC alive.
    ScheduledTaskService::toggle_scheduled_task_with_governance(
        &scheduled_repo,
        &session_task.id,
        false,
        &governance,
    )
    .await
    .expect("toggle disable should succeed");
    assert!(!server.has_active_state().await);
    let disabled_context = server.get_service_context(None).await;
    assert!(disabled_context.context_prompt.trim().is_empty());
    assert!(!disabled_context.context_prompt.contains(&session_task.id));

    // When the session callback is deleted (mirroring runner one-shot completion or orphan cleanup),
    // the session reverts to an idle state with zero ambient service context.
    scheduled_repo
        .delete_scheduled_task(&session_task.id)
        .await
        .expect("session callback deletion should succeed");
    assert!(!server.has_active_state().await);
    let post_completion_context = server.get_service_context(None).await;
    assert!(post_completion_context.context_prompt.trim().is_empty());
}
