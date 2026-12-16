use crate::common;

use sea_orm::{ConnectOptions, Database};
use sea_orm_migration::MigratorTrait;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::mcp::builtin::history::HistoryServer;
use tauri_mcp_agent_lib::mcp::builtin::BuiltinMCPServer;
use tauri_mcp_agent_lib::mcp::schema::JSONSchemaType;
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::models::chat::Message;
use tauri_mcp_agent_lib::repositories::{
    MessageRepository, SessionMetadata, SessionRepository, SessionStatus, SqliteMessageRepository,
    SqliteSessionRepository,
};
use tauri_mcp_agent_lib::{set_message_repository, set_session_repository};
use tokio::sync::{Mutex, OnceCell};

static TEST_DB: OnceCell<Arc<sea_orm::DatabaseConnection>> = OnceCell::const_new();
static FIXTURE_READY: OnceCell<()> = OnceCell::const_new();
static TEST_GUARD: Mutex<()> = Mutex::const_new(());

fn extract_text_content(result: &tauri_mcp_agent_lib::mcp::types::MCPResult) -> String {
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

async fn get_or_create_test_db() -> Arc<sea_orm::DatabaseConnection> {
    TEST_DB
        .get_or_init(|| async {
            common::register_sqlite_vec();
            let unique_suffix = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock should be after unix epoch")
                .as_nanos();
            let db_path = std::env::temp_dir().join(format!(
                "libragent-history-builtins-{}-{}.sqlite",
                std::process::id(),
                unique_suffix
            ));
            let db_url = format!("sqlite:{}?mode=rwc", db_path.display());
            let mut options = ConnectOptions::new(db_url);
            options.min_connections(1);
            options.max_connections(1);
            let db = Arc::new(
                Database::connect(options)
                    .await
                    .expect("history test database should connect"),
            );
            tauri_mcp_agent_lib::migration::Migrator::up(&*db, None)
                .await
                .expect("migrations should run");
            set_session_repository(SqliteSessionRepository::new((*db).clone()));
            set_message_repository(SqliteMessageRepository::new((*db).clone()));
            db
        })
        .await
        .clone()
}

async fn seed_history_fixture() -> Arc<sea_orm::DatabaseConnection> {
    let db = get_or_create_test_db().await;
    FIXTURE_READY
        .get_or_init(|| async {
            let session_repo = SqliteSessionRepository::new((*db).clone());
            let message_repo = SqliteMessageRepository::new((*db).clone());

            session_repo
                .upsert_session(&SessionMetadata {
                    id: "history-session-a".to_string(),
                    name: Some("History Session A".to_string()),
                    status: SessionStatus::Idle,
                    model: "gpt-4.1".to_string(),
                    provider: "openai".to_string(),
                    assistant_id: Some("agent-alpha".to_string()),
                    parent_session_id: None,
                    lineage_id: Some("lineage-alpha".to_string()),
                    depth: Some(0),
                    max_depth: None,
                    max_fanout: None,
                    org_id: None,
                    org_name: None,
                    org_root_session_id: None,
                    created_at: 1_700_000_000_000,
                    updated_at: 1_700_000_100_000,
                    last_viewed_at: None,
                    last_message_at: Some(1_700_000_120_000),
                    last_attention_at: None,
                    last_attention_reason: None,
                    is_bookmarked: false,
                    execution_mode: ExecutionMode::Normal,
                    workspace_override: None,
            workspace_isolation: tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode::Host,
            docker_config: None,
            docker_container_name: None,
            docker_host_workspace_path: None,
            status_reason: None,
            forked_from: None,
            tool_config_override: None,
                })
                .await
                .expect("session A should upsert");

            session_repo
                .upsert_session(&SessionMetadata {
                    id: "history-session-b".to_string(),
                    name: Some("History Session B".to_string()),
                    status: SessionStatus::Busy,
                    model: "gpt-4.1".to_string(),
                    provider: "openai".to_string(),
                    assistant_id: Some("agent-beta".to_string()),
                    parent_session_id: None,
                    lineage_id: Some("lineage-beta".to_string()),
                    depth: Some(0),
                    max_depth: None,
                    max_fanout: None,
                    org_id: None,
                    org_name: None,
                    org_root_session_id: None,
                    created_at: 1_700_001_000_000,
                    updated_at: 1_700_001_100_000,
                    last_viewed_at: None,
                    last_message_at: Some(1_700_001_120_000),
                    last_attention_at: None,
                    last_attention_reason: None,
                    is_bookmarked: false,
                    execution_mode: ExecutionMode::Normal,
                    workspace_override: None,
            workspace_isolation: tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode::Host,
            docker_config: None,
            docker_container_name: None,
            docker_host_workspace_path: None,
            status_reason: None,
            forked_from: None,
            tool_config_override: None,
                })
                .await
                .expect("session B should upsert");

            message_repo
                .insert(&Message {
                    id: "history-message-a1".to_string(),
                    session_id: "history-session-a".to_string(),
                    role: "user".to_string(),
                    content: vec![MCPContent::Text {
                        text: "Need batch knowledge extraction from the daily history.".to_string(),
                    }],
                    tool_calls: None,
                    tool_call_id: None,
                    is_streaming: None,
                    thinking: None,
                    thinking_signature: None,
                    assistant_id: Some("agent-alpha".to_string()),
                    attachments: None,
                    tool_use: None,
                    usage: None,
                    prompt_tokens: None,
                    created_at: 1_700_000_110_000,
                    updated_at: 1_700_000_110_000,
                    source: None,
                    error: None,
                    metadata: None,
                })
                .await
                .expect("message a1 should insert");

            message_repo
                .insert(&Message {
                    id: "history-message-a2".to_string(),
                    session_id: "history-session-a".to_string(),
                    role: "assistant".to_string(),
                    content: vec![MCPContent::Text {
                        text: "Knowledge extraction summary: user wants persistent history search."
                            .to_string(),
                    }],
                    tool_calls: None,
                    tool_call_id: None,
                    is_streaming: None,
                    thinking: None,
                    thinking_signature: None,
                    assistant_id: Some("agent-alpha".to_string()),
                    attachments: None,
                    tool_use: None,
                    usage: None,
                    prompt_tokens: None,
                    created_at: 1_700_000_120_000,
                    updated_at: 1_700_000_120_000,
                    source: None,
                    error: None,
                    metadata: None,
                })
                .await
                .expect("message a2 should insert");

            message_repo
                .insert(&Message {
                    id: "history-message-b1".to_string(),
                    session_id: "history-session-b".to_string(),
                    role: "assistant".to_string(),
                    content: vec![MCPContent::Text {
                        text: "Unrelated beta session content.".to_string(),
                    }],
                    tool_calls: None,
                    tool_call_id: None,
                    is_streaming: None,
                    thinking: None,
                    thinking_signature: None,
                    assistant_id: Some("agent-beta".to_string()),
                    attachments: None,
                    tool_use: None,
                    usage: None,
                    prompt_tokens: None,
                    created_at: 1_700_001_120_000,
                    updated_at: 1_700_001_120_000,
                    source: None,
                    error: None,
                    metadata: None,
                })
                .await
                .expect("message b1 should insert");

            let unicode_heavy_text = format!("HEADER {}{}", "A".repeat(93), "낮".repeat(100));
            message_repo
                .insert(&Message {
                    id: "history-message-unicode".to_string(),
                    session_id: "history-session-a".to_string(),
                    role: "assistant".to_string(),
                    content: vec![MCPContent::Text {
                        text: unicode_heavy_text,
                    }],
                    tool_calls: None,
                    tool_call_id: None,
                    is_streaming: None,
                    thinking: None,
                    thinking_signature: None,
                    assistant_id: Some("agent-alpha".to_string()),
                    attachments: None,
                    tool_use: None,
                    usage: None,
                    prompt_tokens: None,
                    created_at: 1_700_000_125_000,
                    updated_at: 1_700_000_125_000,
                    source: None,
                    error: None,
                    metadata: None,
                })
                .await
                .expect("unicode message should insert");

            let large_text = "L".repeat(3_500);
            message_repo
                .insert(&Message {
                    id: "history-message-large".to_string(),
                    session_id: "history-session-a".to_string(),
                    role: "tool".to_string(),
                    content: vec![MCPContent::Text {
                        text: large_text,
                    }],
                    tool_calls: None,
                    tool_call_id: None,
                    is_streaming: None,
                    thinking: None,
                    thinking_signature: None,
                    assistant_id: Some("agent-alpha".to_string()),
                    attachments: None,
                    tool_use: None,
                    usage: None,
                    prompt_tokens: None,
                    created_at: 1_700_000_130_000,
                    updated_at: 1_700_000_130_000,
                    source: None,
                    error: None,
                    metadata: None,
                })
                .await
                .expect("large message should insert");
        })
        .await;

    db
}

#[test]
fn history_list_tool_status_filter_has_no_default() {
    let list_tool = HistoryServer::tools_static()
        .into_iter()
        .find(|tool| tool.name == "listSessions")
        .expect("list tool should exist");

    let properties = match &list_tool.input_schema.schema_type {
        JSONSchemaType::Object {
            properties: Some(properties),
            ..
        } => properties,
        other => panic!("expected object schema, got {other:?}"),
    };

    let status_schema = properties
        .get("status")
        .expect("list tool should expose status filter");
    assert!(
        status_schema.default.is_none(),
        "optional status filter must not imply a default value"
    );
}

#[test]
fn history_tool_schemas_expose_runtime_defaults() {
    let tools = HistoryServer::tools_static();

    let list_tool = tools
        .iter()
        .find(|tool| tool.name == "listSessions")
        .expect("list tool should exist");
    let read_session_tool = tools
        .iter()
        .find(|tool| tool.name == "readSession")
        .expect("readSession tool should exist");
    let read_message_tool = tools
        .iter()
        .find(|tool| tool.name == "readMessage")
        .expect("readMessage tool should exist");
    let search_tool = tools
        .iter()
        .find(|tool| tool.name == "searchHistory")
        .expect("search tool should exist");

    let list_properties = match &list_tool.input_schema.schema_type {
        JSONSchemaType::Object {
            properties: Some(properties),
            ..
        } => properties,
        other => panic!("expected list object schema, got {other:?}"),
    };
    assert_eq!(list_properties["page"].default, Some(json!(1)));
    assert_eq!(list_properties["pageSize"].default, Some(json!(20)));

    let read_session_properties = match &read_session_tool.input_schema.schema_type {
        JSONSchemaType::Object {
            properties: Some(properties),
            ..
        } => properties,
        other => panic!("expected readSession object schema, got {other:?}"),
    };
    assert_eq!(read_session_properties["page"].default, Some(json!(1)));
    assert_eq!(read_session_properties["pageSize"].default, Some(json!(50)));
    assert_eq!(
        read_session_properties["order"].default,
        Some(json!("desc"))
    );

    let read_message_properties = match &read_message_tool.input_schema.schema_type {
        JSONSchemaType::Object {
            properties: Some(properties),
            ..
        } => properties,
        other => panic!("expected readMessage object schema, got {other:?}"),
    };
    assert_eq!(
        read_message_properties["maxChars"].default,
        Some(json!(50000))
    );

    let search_properties = match &search_tool.input_schema.schema_type {
        JSONSchemaType::Object {
            properties: Some(properties),
            ..
        } => properties,
        other => panic!("expected search object schema, got {other:?}"),
    };
    assert_eq!(search_properties["page"].default, Some(json!(1)));
    assert_eq!(search_properties["pageSize"].default, Some(json!(20)));
}

#[tokio::test]
async fn history_list_filters_sessions_and_exposes_ids() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    let result = server
        .call_tool(
            "listSessions",
            json!({
                "agentId": "agent-alpha",
                "status": "idle",
                "page": 1,
                "pageSize": 10
            }),
            None,
        )
        .await
        .expect("list should succeed");

    assert_eq!(result.is_error, Some(false));
    let text = extract_text_content(&result);
    assert!(text.contains("history-session-a"));
    assert!(!text.contains("history-session-b"));
    assert!(text.contains("Use history__readSession(sessionId=\"...\")"));

    let structured = result
        .structured_content
        .expect("structured content expected");
    assert_eq!(structured["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(structured["sessions"][0]["sessionId"], "history-session-a");
    assert_eq!(structured["sessions"][0]["messageCount"], 4);
}

#[tokio::test]
async fn history_read_session_and_message_are_paginated() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    // Default order is desc (newest first).
    let read_session = server
        .call_tool(
            "readSession",
            json!({
                "sessionId": "history-session-a",
                "page": 1,
                "pageSize": 2
            }),
            None,
        )
        .await
        .expect("readSession should succeed");

    let structured = read_session
        .structured_content
        .expect("structured content expected");
    assert_eq!(structured["session"]["sessionId"], "history-session-a");
    assert_eq!(structured["order"], "desc");
    assert_eq!(structured["messages"]["items"].as_array().unwrap().len(), 2);
    assert_eq!(structured["messages"]["totalItems"], 4);
    assert_eq!(structured["messages"]["totalPages"], 2);
    assert_eq!(
        structured["messages"]["items"][0]["messageId"],
        "history-message-large"
    );
    assert_eq!(
        structured["messages"]["items"][1]["messageId"],
        "history-message-unicode"
    );

    let read_session_asc = server
        .call_tool(
            "readSession",
            json!({
                "sessionId": "history-session-a",
                "page": 1,
                "pageSize": 2,
                "order": "asc"
            }),
            None,
        )
        .await
        .expect("readSession asc should succeed");
    let structured_asc = read_session_asc
        .structured_content
        .expect("structured content expected");
    assert_eq!(structured_asc["order"], "asc");
    assert_eq!(
        structured_asc["messages"]["items"][0]["messageId"],
        "history-message-a1"
    );
    assert_eq!(
        structured_asc["messages"]["items"][1]["messageId"],
        "history-message-a2"
    );

    // maxChars above content length returns the full body in one call.
    let read_message = server
        .call_tool(
            "readMessage",
            json!({
                "messageId": "history-message-large",
                "offsetChars": 0,
                "maxChars": 4000
            }),
            None,
        )
        .await
        .expect("readMessage should succeed");

    let structured = read_message
        .structured_content
        .expect("structured content expected");
    assert_eq!(structured["chunkLength"], 3500);
    assert_eq!(structured["hasMore"], false);
    assert_eq!(structured["nextOffset"], Value::Null);
    assert_eq!(
        structured["contentChunk"].as_str().expect("chunk text"),
        "L".repeat(3500)
    );

    // Explicit smaller maxChars still paginates.
    let read_message_chunked = server
        .call_tool(
            "readMessage",
            json!({
                "messageId": "history-message-large",
                "offsetChars": 0,
                "maxChars": 3000
            }),
            None,
        )
        .await
        .expect("chunked readMessage should succeed");
    let structured_chunked = read_message_chunked
        .structured_content
        .expect("structured content expected");
    assert_eq!(structured_chunked["chunkLength"], 3000);
    assert_eq!(structured_chunked["hasMore"], true);
    assert_eq!(structured_chunked["nextOffset"], 3000);
}

#[tokio::test]
async fn history_read_session_order_is_case_insensitive_and_rejects_invalid() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    let upper = server
        .call_tool(
            "readSession",
            json!({
                "sessionId": "history-session-a",
                "page": 1,
                "pageSize": 1,
                "order": "DESC"
            }),
            None,
        )
        .await
        .expect("uppercase DESC should succeed");
    assert_eq!(upper.is_error, Some(false));
    let structured = upper
        .structured_content
        .expect("structured content expected");
    assert_eq!(structured["order"], "desc");
    assert_eq!(
        structured["messages"]["items"][0]["messageId"],
        "history-message-large"
    );

    let invalid = server
        .call_tool(
            "readSession",
            json!({
                "sessionId": "history-session-a",
                "order": "sideways"
            }),
            None,
        )
        .await
        .expect("invalid order should return MCP error result");
    assert_eq!(invalid.is_error, Some(true));
    let text = extract_text_content(&invalid);
    assert!(text.contains("Invalid order"));
    assert!(text.contains("sideways"));
}

#[tokio::test]
async fn history_read_message_clamps_max_chars_above_cap() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let session_repo = SqliteSessionRepository::new((*db).clone());
    let message_repo = SqliteMessageRepository::new((*db).clone());

    // Isolated session so shared fixture message counts stay stable.
    session_repo
        .upsert_session(&SessionMetadata {
            id: "history-session-oversized".to_string(),
            name: Some("Oversized Clamp Session".to_string()),
            status: SessionStatus::Idle,
            model: "gpt-4.1".to_string(),
            provider: "openai".to_string(),
            assistant_id: Some("agent-alpha".to_string()),
            parent_session_id: None,
            lineage_id: Some("lineage-oversized".to_string()),
            depth: Some(0),
            max_depth: None,
            max_fanout: None,
            org_id: None,
            org_name: None,
            org_root_session_id: None,
            created_at: 1_700_002_000_000,
            updated_at: 1_700_002_100_000,
            last_viewed_at: None,
            last_message_at: Some(1_700_002_120_000),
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
        })
        .await
        .expect("oversized session should upsert");

    let oversized = "X".repeat(51_000);
    message_repo
        .insert(&Message {
            id: "history-message-oversized".to_string(),
            session_id: "history-session-oversized".to_string(),
            role: "assistant".to_string(),
            content: vec![MCPContent::Text { text: oversized }],
            tool_calls: None,
            tool_call_id: None,
            is_streaming: None,
            thinking: None,
            thinking_signature: None,
            assistant_id: Some("agent-alpha".to_string()),
            attachments: None,
            tool_use: None,
            usage: None,
            prompt_tokens: None,
            created_at: 1_700_002_120_000,
            updated_at: 1_700_002_120_000,
            source: None,
            error: None,
            metadata: None,
        })
        .await
        .expect("oversized message should insert");

    let server = HistoryServer::new("history-session-oversized".to_string(), db)
        .await
        .expect("server should initialize");

    let result = server
        .call_tool(
            "readMessage",
            json!({
                "messageId": "history-message-oversized",
                "offsetChars": 0,
                "maxChars": 100_000
            }),
            None,
        )
        .await
        .expect("readMessage should succeed");

    let structured = result
        .structured_content
        .expect("structured content expected");
    assert_eq!(structured["totalChars"], 51_000);
    assert_eq!(structured["chunkLength"], 50_000);
    assert_eq!(structured["hasMore"], true);
    assert_eq!(structured["nextOffset"], 50_000);
    assert_eq!(
        structured["contentChunk"]
            .as_str()
            .expect("chunk text")
            .chars()
            .count(),
        50_000
    );

    message_repo
        .delete_by_id("history-message-oversized")
        .await
        .expect("cleanup oversized message");
    session_repo
        .delete_session("history-session-oversized")
        .await
        .expect("cleanup oversized session");
}

#[tokio::test]
async fn history_search_returns_filtered_snippets() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    let result = server
        .call_tool(
            "searchHistory",
            json!({
                "query": "knowledge extraction summary",
                "agentId": "agent-alpha",
                "roles": ["assistant"],
                "page": 1,
                "pageSize": 10
            }),
            Some("history-session-a".to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(text.contains("history-message-a2"));
    assert!(!text.contains("history-message-b1"));
    assert!(text.contains("`history-session-a`"));
    assert!(text.contains("Use history__readSession(sessionId=\"...\")"));
    assert!(text.contains("Use history__readMessage(messageId=\"...\")"));

    let structured = result
        .structured_content
        .expect("structured content expected");
    let matches = structured["matches"].as_array().expect("matches array");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["sessionId"], "history-session-a");
    assert_eq!(matches[0]["messageId"], "history-message-a2");
    assert_eq!(matches[0]["role"], "assistant");
    assert!(matches[0]["snippet"]
        .as_str()
        .expect("snippet")
        .contains("Knowledge extraction summary"));
}

#[tokio::test]
async fn history_list_is_stably_sorted_for_pagination() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    let first_page = server
        .call_tool(
            "listSessions",
            json!({
                "page": 1,
                "pageSize": 1
            }),
            None,
        )
        .await
        .expect("first list page should succeed");
    let first_structured = first_page
        .structured_content
        .expect("structured content expected");
    assert_eq!(
        first_structured["sessions"][0]["sessionId"],
        "history-session-b"
    );

    let second_page = server
        .call_tool(
            "listSessions",
            json!({
                "page": 2,
                "pageSize": 1
            }),
            None,
        )
        .await
        .expect("second list page should succeed");
    let second_structured = second_page
        .structured_content
        .expect("structured content expected");
    assert_eq!(
        second_structured["sessions"][0]["sessionId"],
        "history-session-a"
    );
}

#[tokio::test]
async fn history_search_handles_multibyte_snippets_without_panic() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    let result = server
        .call_tool(
            "searchHistory",
            json!({
                "query": "HEADER",
                "agentId": "agent-alpha",
                "roles": ["assistant"],
                "page": 1,
                "pageSize": 10
            }),
            Some("history-session-a".to_string()),
        )
        .await
        .expect("search should succeed");

    assert_eq!(result.is_error, Some(false));
    let structured = result
        .structured_content
        .expect("structured content expected");
    let matches = structured["matches"].as_array().expect("matches array");
    assert!(
        matches
            .iter()
            .any(|item| item["messageId"] == "history-message-unicode"),
        "unicode message should appear in search matches"
    );
    let unicode_match = matches
        .iter()
        .find(|item| item["messageId"] == "history-message-unicode")
        .expect("unicode match");
    assert!(unicode_match["snippet"]
        .as_str()
        .expect("snippet")
        .contains('낮'));
}

#[tokio::test]
async fn history_search_reports_missing_session_as_not_found() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    let result = server
        .call_tool(
            "searchHistory",
            json!({
                "query": "history",
                "sessionId": "missing-session"
            }),
            Some("history-session-a".to_string()),
        )
        .await
        .expect("search should return an MCP error result");

    assert_eq!(result.is_error, Some(true));
    let text = extract_text_content(&result);
    assert!(text.contains("Session 'missing-session' not found"));
    assert!(!text.contains("did not match the provided filters"));
}

#[tokio::test]
async fn history_read_responses_keep_follow_up_ids_in_text() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    let read_session = server
        .call_tool(
            "readSession",
            json!({
                "sessionId": "history-session-a",
                "page": 1,
                "pageSize": 2,
                "order": "asc"
            }),
            None,
        )
        .await
        .expect("readSession should succeed");
    let read_session_text = extract_text_content(&read_session);
    assert!(read_session_text.contains("history-session-a"));
    assert!(read_session_text.contains("history-message-a1"));
    assert!(read_session_text.contains("history-message-a2"));
    assert!(read_session_text.contains("totalPages=2"));
    assert!(read_session_text.contains("Use history__readMessage(messageId=\"...\")"));

    let read_message = server
        .call_tool(
            "readMessage",
            json!({
                "messageId": "history-message-large",
                "offsetChars": 0,
                "maxChars": 3000
            }),
            None,
        )
        .await
        .expect("readMessage should succeed");
    let read_message_text = extract_text_content(&read_message);
    assert!(read_message_text.contains("history-message-large"));
    assert!(read_message_text.contains("history-session-a"));
    assert!(read_message_text.contains("Next offset: 3000"));
    assert!(read_message_text.contains(
        "Use history__readMessage(messageId=\"history-message-large\", offsetChars=3000) for the next chunk",
    ));
}
