//! Shared imports, test database, and seeded fixture for the
//! history_builtin_tests parts (#3681). The DB/migration setup and the
//! seeded fixture live here so each scenario module stays a thin list of
//! tool-call assertions.

use crate::common;

pub use sea_orm::{ConnectOptions, Database};
pub use sea_orm_migration::MigratorTrait;
pub use serde_json::{json, Value};
pub use std::sync::Arc;
pub use std::time::{SystemTime, UNIX_EPOCH};
pub use tauri_mcp_agent_lib::agent::ExecutionMode;
pub use tauri_mcp_agent_lib::mcp::builtin::history::HistoryServer;
pub use tauri_mcp_agent_lib::mcp::builtin::BuiltinMCPServer;
pub use tauri_mcp_agent_lib::mcp::schema::JSONSchemaType;
pub use tauri_mcp_agent_lib::mcp::types::MCPContent;
pub use tauri_mcp_agent_lib::models::chat::Message;
pub use tauri_mcp_agent_lib::repositories::{
    MessageRepository, SessionMetadata, SessionRepository, SessionStatus, SqliteMessageRepository,
    SqliteSessionRepository,
};
pub use tauri_mcp_agent_lib::{set_message_repository, set_session_repository};
pub use tokio::sync::{Mutex, OnceCell};

pub static TEST_DB: OnceCell<Arc<sea_orm::DatabaseConnection>> = OnceCell::const_new();
pub static FIXTURE_READY: OnceCell<()> = OnceCell::const_new();
pub static TEST_GUARD: Mutex<()> = Mutex::const_new(());

pub fn extract_text_content(result: &tauri_mcp_agent_lib::mcp::types::MCPResult) -> String {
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

pub async fn get_or_create_test_db() -> Arc<sea_orm::DatabaseConnection> {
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

pub async fn seed_history_fixture() -> Arc<sea_orm::DatabaseConnection> {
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
