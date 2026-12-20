// Shared imports and helpers for the session_repository_tests parts.
//
// The 817-line session_repository_tests.rs was split into focused parts
// (#3688); the shared fixtures live here, following the
// workspace_search_tests/harness.rs pattern. Helper bodies are verbatim
// copies from the former monolith (visibility widened to pub).

use crate::common;

pub use sea_orm::{ActiveModelTrait, ConnectionTrait, DatabaseBackend, Set, Statement};
pub use sea_orm_migration::{
    prelude::{MigrationName, SchemaManager},
    MigratorTrait,
};
pub use std::str::FromStr;
pub use tauri_mcp_agent_lib::agent::ExecutionMode;
pub use tauri_mcp_agent_lib::entity::session;
pub use tauri_mcp_agent_lib::migration::Migrator;
pub use tauri_mcp_agent_lib::repositories::{
    SessionMetadata, SessionRepository, SessionStatus, SessionToolOverride, SqliteSessionRepository,
};

pub async fn setup_repo() -> SqliteSessionRepository {
    let db = common::setup_test_db_with_migrations().await;
    SqliteSessionRepository::new(db)
}

/// Number of `sessions` columns named `column` (0 or 1 after migrations).
pub async fn sessions_column_count(db: &sea_orm::DatabaseConnection, column: &str) -> i64 {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            &format!(
                "SELECT COUNT(*) as c FROM pragma_table_info('sessions') WHERE name = '{column}'"
            ),
            [],
        ))
        .await
        .expect("pragma query");
    row.expect("query row").try_get("", "c").expect("count")
}

pub fn build_session(id: &str, updated_at: i64) -> SessionMetadata {
    SessionMetadata {
        id: id.to_string(),
        name: Some(format!("Session {id}")),
        status: SessionStatus::Idle,
        model: "gpt-4".to_string(),
        provider: "openai".to_string(),
        assistant_id: None,
        parent_session_id: None,
        lineage_id: None,
        depth: None,
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: updated_at,
        updated_at,
        last_viewed_at: None,
        last_message_at: None,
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
