use crate::common;

use migration::MigratorTrait;
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sea_orm::{DatabaseConnection, SqlxSqliteConnector};
use serde_json::json;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::mcp::builtin::agent::handlers::{
    list_agent_configs_for_test, list_delegated_sessions_for_test,
};
use tauri_mcp_agent_lib::mcp::types::{MCPContent, MCPResult};
use tauri_mcp_agent_lib::migration::Migrator;
use tauri_mcp_agent_lib::repositories::{
    AssistantRepository, SessionMetadata, SessionRepository, SessionStatus,
    SqliteAssistantRepository, SqliteMCPServerRepository, SqliteSessionRepository,
};
use tauri_mcp_agent_lib::utils::sqlite::format_sqlite_url;
use tauri_mcp_agent_lib::{set_mcp_server_repository, set_session_repository};
use tempfile::TempDir;
use tokio::sync::{Mutex, OnceCell};

struct TestContext {
    _temp_dir: TempDir,
    db: DatabaseConnection,
}

static TEST_CONTEXT: OnceCell<TestContext> = OnceCell::const_new();
static TEST_GUARD: Mutex<()> = Mutex::const_new(());
static TEST_ID: AtomicU64 = AtomicU64::new(0);

async fn test_db() -> DatabaseConnection {
    TEST_CONTEXT
        .get_or_init(|| async {
            common::register_sqlite_vec();
            let temp_dir = tempfile::tempdir().expect("temp dir should create");
            let db_path = temp_dir.path().join("agent-list-pagination-tests.db");
            let url = format_sqlite_url(&db_path.to_string_lossy());
            let options = SqliteConnectOptions::from_str(&url)
                .expect("sqlite url should be valid")
                .create_if_missing(true);
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(options)
                .await
                .expect("sqlite pool should connect");
            let db = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);
            Migrator::up(&db, None)
                .await
                .expect("migrations should run");
            set_session_repository(SqliteSessionRepository::new(db.clone()));
            set_mcp_server_repository(SqliteMCPServerRepository::new(db.clone()));
            TestContext {
                _temp_dir: temp_dir,
                db,
            }
        })
        .await
        .db
        .clone()
}

fn extract_text(result: &MCPResult) -> String {
    result
        .content
        .as_ref()
        .expect("text content expected")
        .iter()
        .filter_map(|content| match content {
            MCPContent::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn next_test_id() -> u64 {
    TEST_ID.fetch_add(1, Ordering::Relaxed)
}

fn build_session(
    id: &str,
    name: &str,
    parent_session_id: Option<&str>,
    status: SessionStatus,
    timestamp: i64,
) -> SessionMetadata {
    SessionMetadata {
        id: id.to_string(),
        name: Some(name.to_string()),
        status,
        model: "gpt-4.1".to_string(),
        provider: "openai".to_string(),
        assistant_id: Some("assistant-list-test".to_string()),
        parent_session_id: parent_session_id.map(ToOwned::to_owned),
        lineage_id: Some(format!("lineage-{id}")),
        depth: Some(if parent_session_id.is_some() { 1 } else { 0 }),
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: timestamp,
        updated_at: timestamp,
        last_viewed_at: None,
        last_message_at: Some(timestamp),
        last_attention_at: None,
        last_attention_reason: None,
        is_bookmarked: false,
        execution_mode: ExecutionMode::Normal,
        workspace_override: None,
        workspace_isolation:
            tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    }
}

#[tokio::test]
async fn list_configs_keeps_table_contiguous_and_adds_pagination_note_after_rows() {
    let _guard = TEST_GUARD.lock().await;
    let db = test_db().await;
    let repo = SqliteAssistantRepository::new(db.clone());
    let test_id = next_test_id();
    let query = format!("cfg-pagination-{test_id}");

    for index in 0..3 {
        repo.create_assistant(
            format!("agent-{test_id}-{index}"),
            format!("{query}-agent-{index}"),
            json!({
                "description": format!("{query} description {index}"),
                "allowedBuiltInServiceAliases": ["workspace"],
                "mcpServerIds": []
            })
            .to_string(),
        )
        .await
        .expect("assistant should be created");
    }

    let result = list_agent_configs_for_test(
        &db,
        &json!({
            "query": query,
            "limit": 2,
            "offset": 1
        }),
    )
    .await
    .expect("list should succeed");

    let text = extract_text(&result);
    assert!(text.contains("|---|---|---|\n|"));
    assert!(text.contains("Showing 2 to 3 of 3 items"));
}

#[tokio::test]
async fn list_configs_empty_page_reports_no_results_without_invalid_range() {
    let _guard = TEST_GUARD.lock().await;
    let db = test_db().await;
    let repo = SqliteAssistantRepository::new(db.clone());
    let test_id = next_test_id();
    let query = format!("cfg-empty-{test_id}");

    repo.create_assistant(
        format!("agent-empty-{test_id}"),
        format!("{query}-agent"),
        json!({
            "description": format!("{query} description"),
            "allowedBuiltInServiceAliases": ["workspace"],
            "mcpServerIds": []
        })
        .to_string(),
    )
    .await
    .expect("assistant should be created");

    let result = list_agent_configs_for_test(
        &db,
        &json!({
            "query": query,
            "limit": 2,
            "offset": 5
        }),
    )
    .await
    .expect("list should succeed");

    let text = extract_text(&result);
    assert!(text.contains("No results for this page (offset 5, limit 2). Try a smaller offset."));
    assert!(!text.contains("Showing 6 to 5"));
}

#[tokio::test]
async fn list_sessions_paginates_child_ids_before_rendering_current_page() {
    let _guard = TEST_GUARD.lock().await;
    let db = test_db().await;
    let repo = SqliteSessionRepository::new(db);
    let test_id = next_test_id();
    let parent_id = format!("parent-session-{test_id}");

    repo.upsert_session(&build_session(
        &parent_id,
        "Parent Session",
        None,
        SessionStatus::Idle,
        1_700_100_000_000,
    ))
    .await
    .expect("parent session should be created");

    for index in 0..25 {
        let child_id = format!("child-session-{test_id}-{index}");
        repo.upsert_session(&build_session(
            &child_id,
            &format!("Child Session {index}"),
            Some(&parent_id),
            if index % 2 == 0 {
                SessionStatus::Idle
            } else {
                SessionStatus::Busy
            },
            1_700_100_000_100 + index as i64,
        ))
        .await
        .expect("child session should be created");
    }

    let result = list_delegated_sessions_for_test(
        &parent_id,
        &json!({
            "limit": 2,
            "offset": 20
        }),
    )
    .await
    .expect("list should succeed");

    let text = extract_text(&result);
    assert!(text.contains("Found 25 sub-agent sessions."));
    assert!(text.contains("|---|---|---|---|\n|"));
    assert!(text.contains(
        "Showing 21 to 22 of 25 items. Call this tool again with offset: 22 to see more"
    ));
    assert!(
        text.contains("Use agent__checkSession(\""),
        "non-empty list should suggest checkSession with a concrete sessionId: {text}"
    );
    assert!(
        !text.contains("checkSession(sessionId) to get results"),
        "must not use placeholder sessionId nudge: {text}"
    );

    let structured = result
        .structured_content
        .expect("structured content expected");
    assert_eq!(structured["total"], 25);
    assert_eq!(
        structured["sessions"]
            .as_array()
            .expect("sessions array expected")
            .len(),
        2
    );
    assert_eq!(
        structured["sessions"][0]["assistantId"],
        "assistant-list-test"
    );
    let next_actions = structured["nextActions"]
        .as_array()
        .expect("nextActions array expected");
    assert_eq!(next_actions.len(), 1);
    assert_eq!(next_actions[0]["toolName"], "agent__checkSession");
    let first_session_id = structured["sessions"][0]["id"]
        .as_str()
        .expect("first session id");
    assert_eq!(
        next_actions[0]["args"]["sessionId"].as_str(),
        Some(first_session_id),
        "nextActions must carry the concrete listed sessionId"
    );
    assert_eq!(next_actions[0]["args"]["wait"], false);
}

#[tokio::test]
async fn list_sessions_empty_page_reports_no_results_without_invalid_range() {
    let _guard = TEST_GUARD.lock().await;
    let db = test_db().await;
    let repo = SqliteSessionRepository::new(db);
    let test_id = next_test_id();
    let parent_id = format!("parent-empty-{test_id}");

    repo.upsert_session(&build_session(
        &parent_id,
        "Parent Empty Session",
        None,
        SessionStatus::Idle,
        1_700_200_000_000,
    ))
    .await
    .expect("parent session should be created");

    for index in 0..3 {
        let child_id = format!("child-empty-{test_id}-{index}");
        repo.upsert_session(&build_session(
            &child_id,
            &format!("Child Empty {index}"),
            Some(&parent_id),
            SessionStatus::Idle,
            1_700_200_000_100 + index as i64,
        ))
        .await
        .expect("child session should be created");
    }

    let result = list_delegated_sessions_for_test(
        &parent_id,
        &json!({
            "limit": 2,
            "offset": 5
        }),
    )
    .await
    .expect("list should succeed");

    let text = extract_text(&result);
    assert!(text.contains("No results for this page (offset 5, limit 2). Try a smaller offset."));
    assert!(!text.contains("Showing 6 to 5"));
    assert!(
        !text.contains("Use agent__checkSession("),
        "empty page must not nudge checkSession without a listed id: {text}"
    );
}

#[tokio::test]
async fn list_sessions_empty_total_does_not_nudge_check_session() {
    let _guard = TEST_GUARD.lock().await;
    let db = test_db().await;
    let repo = SqliteSessionRepository::new(db);
    let test_id = next_test_id();
    let parent_id = format!("parent-zero-{test_id}");

    repo.upsert_session(&build_session(
        &parent_id,
        "Parent Zero Children",
        None,
        SessionStatus::Idle,
        1_700_300_000_000,
    ))
    .await
    .expect("parent session should be created");

    let result = list_delegated_sessions_for_test(&parent_id, &json!({}))
        .await
        .expect("list should succeed");

    let text = extract_text(&result);
    assert!(text.contains("Found 0 sub-agent sessions."));
    assert!(
        text.contains("do not call agent__checkSession without a listed sessionId"),
        "empty list must block phantom checkSession: {text}"
    );
    assert!(
        !text.contains("Use agent__checkSession("),
        "empty list must not suggest checkSession: {text}"
    );

    let structured = result
        .structured_content
        .expect("structured content expected");
    assert_eq!(structured["total"], 0);
    assert!(
        structured.get("nextActions").is_none(),
        "empty list must omit checkSession nextActions: {structured}"
    );
}

fn result_size(result: &MCPResult) -> usize {
    serde_json::to_string(result)
        .expect("result should serialize")
        .len()
}

async fn create_sixty_assistants(db: &DatabaseConnection, tag: &str) {
    let repo = SqliteAssistantRepository::new(db.clone());
    for index in 0..60 {
        repo.create_assistant(
            format!("{tag}-id-{index}"),
            format!("{tag}-assistant-{index}"),
            json!({
                "description": format!(
                    "{tag} specialist number {index} that helps with research, drafting and review of long documents"
                ),
                "systemPrompt": "You are a careful specialist. ".repeat(40),
                "allowedBuiltInServiceAliases": ["workspace", "agent", "scheduled_task"],
                "mcpServerIds": []
            })
            .to_string(),
        )
        .await
        .expect("assistant should be created");
    }
}

#[tokio::test]
async fn list_configs_default_is_a_short_summary_and_verbose_keeps_details() {
    let _guard = TEST_GUARD.lock().await;
    let db = test_db().await;
    let tag = format!("sum{}", next_test_id());
    create_sixty_assistants(&db, &tag).await;

    let summary = list_agent_configs_for_test(&db, &json!({ "query": tag, "limit": 60 }))
        .await
        .expect("summary list should succeed");
    let verbose =
        list_agent_configs_for_test(&db, &json!({ "query": tag, "limit": 60, "verbose": true }))
            .await
            .expect("verbose list should succeed");

    eprintln!(
        "RAW_SIZE summary={} verbose={}",
        result_size(&summary),
        result_size(&verbose)
    );
    let default_page = list_agent_configs_for_test(&db, &json!({ "query": tag }))
        .await
        .expect("default page should succeed");
    eprintln!("RAW_SIZE default_page_20={}", result_size(&default_page));
    assert!(extract_text(&default_page).contains("Narrow the list with query"));

    let summary_text = extract_text(&summary);
    assert!(summary_text.contains("| Name | ID | Description |"));
    assert!(!summary_text.contains("Capabilities"));
    assert!(summary_text.contains("verbose=true"));
    let verbose_text = extract_text(&verbose);
    assert!(verbose_text.contains("| Name | ID | Capabilities | Servers | Description |"));

    let summary_json = serde_json::to_string(&summary).unwrap();
    assert!(!summary_json.contains("systemPrompt"));
    assert!(serde_json::to_string(&verbose)
        .unwrap()
        .contains("systemPrompt"));

    assert!(result_size(&summary) * 2 < result_size(&verbose));
}

#[tokio::test]
async fn list_configs_query_matches_id_for_detail_lookup() {
    let _guard = TEST_GUARD.lock().await;
    let db = test_db().await;
    let tag = format!("idq{}", next_test_id());
    create_sixty_assistants(&db, &tag).await;

    let result = list_agent_configs_for_test(
        &db,
        &json!({ "query": format!("{tag}-id-7"), "verbose": true }),
    )
    .await
    .expect("lookup should succeed");

    let text = extract_text(&result);
    assert!(text.contains(&format!("`{tag}-id-7`")));
    assert!(text.contains("Capabilities"));
}
