use crate::common;

use sea_orm::{ActiveModelTrait, ConnectionTrait, DatabaseBackend, Set, Statement};
use sea_orm_migration::{
    prelude::{MigrationName, SchemaManager},
    MigratorTrait,
};
use std::str::FromStr;
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::entity::session;
use tauri_mcp_agent_lib::migration::Migrator;
use tauri_mcp_agent_lib::repositories::{
    SessionMetadata, SessionRepository, SessionStatus, SessionToolOverride, SqliteSessionRepository,
};

async fn setup_repo() -> SqliteSessionRepository {
    let db = common::setup_test_db_with_migrations().await;
    SqliteSessionRepository::new(db)
}

/// Number of `sessions` columns named `column` (0 or 1 after migrations).
async fn sessions_column_count(db: &sea_orm::DatabaseConnection, column: &str) -> i64 {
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

fn build_session(id: &str, updated_at: i64) -> SessionMetadata {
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

fn preflight_metrics() -> tauri_mcp_agent_lib::agent::events::PreflightTokenMetrics {
    tauri_mcp_agent_lib::agent::events::PreflightTokenMetrics {
        conservative_prompt_tokens: 10_000,
        prompt_anchored_total_tokens: 12_000,
        safe_input_token_limit: 100_000,
        measured_output_tokens_reserve: 4_000,
        effective_input_budget: 96_000,
        total_budget_tokens: 14_000,
        system_prompt_tokens: 3_000,
        tools_tokens: 1_500,
        selected_message_count: 12,
        compact_summary_injected: false,
        preserved_calibration_ratio: Some(0.85),
    }
}

#[tokio::test]
async fn last_error_column_round_trip_clear_and_guards() {
    // repository round-trips, clears, and guards it.
    let db = common::setup_test_db_with_migrations().await;
    let repo = SqliteSessionRepository::new(db.clone());

    assert_eq!(
        sessions_column_count(&db, "last_error").await,
        1,
        "the last_error column must exist after migrations"
    );

    let session = build_session("last-error-roundtrip", 1_000);
    repo.upsert_session(&session).await.expect("insert");

    let summary = tauri_mcp_agent_lib::agent::llm::types::SessionLastError {
        error_type: tauri_mcp_agent_lib::agent::llm::types::AgentRuntimeErrorType::AiServiceError,
        error_class: Some(
            tauri_mcp_agent_lib::agent::llm::types::AgentRuntimeErrorClass::ServerFault,
        ),
        error_code: Some("HTTP_503".to_string()),
        recoverable: false,
    };
    repo.set_last_error("last-error-roundtrip", Some(&summary))
        .await
        .expect("store");
    let stored = repo
        .get_last_error("last-error-roundtrip")
        .await
        .expect("load")
        .expect("summary");
    assert_eq!(stored.error_code.as_deref(), Some("HTTP_503"));
    assert!(!stored.recoverable);

    // A stored value that is not valid JSON reads as no summary.
    db.execute(Statement::from_sql_and_values(
        DatabaseBackend::Sqlite,
        "UPDATE sessions SET last_error = ? WHERE id = ?",
        [
            "not-json".to_string().into(),
            "last-error-roundtrip".to_string().into(),
        ],
    ))
    .await
    .expect("corrupt the column");
    assert!(repo
        .get_last_error("last-error-roundtrip")
        .await
        .expect("load")
        .is_none());

    // A status change clears the summary; `upsert_session` never touches it.
    repo.set_last_error("last-error-roundtrip", Some(&summary))
        .await
        .expect("store again");
    repo.update_status("last-error-roundtrip", SessionStatus::Busy, None)
        .await
        .expect("status change");
    assert!(repo
        .get_last_error("last-error-roundtrip")
        .await
        .expect("load")
        .is_none());

    repo.set_last_error("last-error-roundtrip", Some(&summary))
        .await
        .expect("store again");
    repo.upsert_session(&session).await.expect("upsert");
    assert!(repo
        .get_last_error("last-error-roundtrip")
        .await
        .expect("load")
        .is_some());
}

#[tokio::test]
async fn last_preflight_token_metrics_round_trip_clear_and_guards() {
    // #3526: the migration adds the column, the repository round-trips it, a
    // status change keeps it, `upsert_session` never clobbers it, and an
    // explicit `None` (history reset) clears it.
    let db = common::setup_test_db_with_migrations().await;
    let repo = SqliteSessionRepository::new(db.clone());

    assert_eq!(
        sessions_column_count(&db, "last_preflight_token_metrics").await,
        1,
        "the last_preflight_token_metrics column must exist after migrations"
    );

    let session = build_session("preflight-roundtrip", 1_000);
    repo.upsert_session(&session).await.expect("insert");
    assert!(
        repo.get_last_preflight_token_metrics("preflight-roundtrip")
            .await
            .expect("load")
            .is_none(),
        "a fresh session has no stored metrics"
    );

    let metrics = preflight_metrics();
    repo.set_last_preflight_token_metrics("preflight-roundtrip", Some(&metrics))
        .await
        .expect("store");
    let stored = repo
        .get_last_preflight_token_metrics("preflight-roundtrip")
        .await
        .expect("load")
        .expect("metrics");
    assert_eq!(stored, metrics);

    // Stored text that is not valid JSON reads as no metrics.
    db.execute(Statement::from_sql_and_values(
        DatabaseBackend::Sqlite,
        "UPDATE sessions SET last_preflight_token_metrics = ? WHERE id = ?",
        [
            "not-json".to_string().into(),
            "preflight-roundtrip".to_string().into(),
        ],
    ))
    .await
    .expect("corrupt the column");
    assert!(repo
        .get_last_preflight_token_metrics("preflight-roundtrip")
        .await
        .expect("load")
        .is_none());

    // The gauge must survive a status change and a metadata upsert: unlike
    // `last_error`, a turn ending is exactly when these numbers matter.
    repo.set_last_preflight_token_metrics("preflight-roundtrip", Some(&metrics))
        .await
        .expect("store again");
    repo.update_status("preflight-roundtrip", SessionStatus::Busy, None)
        .await
        .expect("status change");
    repo.upsert_session(&session).await.expect("upsert");
    assert_eq!(
        repo.get_last_preflight_token_metrics("preflight-roundtrip")
            .await
            .expect("load")
            .expect("metrics survive status change and upsert"),
        metrics
    );

    // A history reset clears them.
    repo.set_last_preflight_token_metrics("preflight-roundtrip", None)
        .await
        .expect("clear");
    assert!(repo
        .get_last_preflight_token_metrics("preflight-roundtrip")
        .await
        .expect("load")
        .is_none());
}

#[tokio::test]
async fn create_and_get_session() {
    let repo = setup_repo().await;
    let mut session = build_session("test-session-1", 1_000);
    session.name = Some("Test Session".to_string());

    repo.upsert_session(&session)
        .await
        .expect("session should insert");

    let retrieved = repo
        .get_session("test-session-1")
        .await
        .expect("session lookup should succeed")
        .expect("session should exist");

    assert_eq!(retrieved.id, "test-session-1");
    assert_eq!(retrieved.name.as_deref(), Some("Test Session"));
    assert_eq!(retrieved.status, SessionStatus::Idle);
}

#[tokio::test]
async fn update_status_persists_new_timestamp() {
    let repo = setup_repo().await;
    let session = build_session("test-session-2", 2_000);

    repo.upsert_session(&session)
        .await
        .expect("session should insert");

    tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
    repo.update_status("test-session-2", SessionStatus::Busy, None)
        .await
        .expect("status update should succeed");

    let retrieved = repo
        .get_session("test-session-2")
        .await
        .expect("session lookup should succeed")
        .expect("session should exist");

    assert_eq!(retrieved.status, SessionStatus::Busy);
    assert!(retrieved.updated_at > session.updated_at);
}

#[tokio::test]
async fn status_reason_is_stored_with_the_status_and_cleared_by_the_next_change() {
    let db = common::setup_test_db_with_migrations().await;
    let repo = SqliteSessionRepository::new(db.clone());
    repo.upsert_session(&build_session("failed-session", 1_000))
        .await
        .expect("session should insert");

    repo.update_status(
        "failed-session",
        SessionStatus::Error,
        Some("Attach container 'dev-box' was not found"),
    )
    .await
    .expect("status update should succeed");

    // A new repository over the same database reads what an app restart reads.
    let reopened = SqliteSessionRepository::new(db);
    let failed = reopened
        .get_session("failed-session")
        .await
        .expect("session lookup should succeed")
        .expect("session should exist");
    assert_eq!(failed.status, SessionStatus::Error);
    assert_eq!(
        failed.status_reason.as_deref(),
        Some("Attach container 'dev-box' was not found")
    );
    let json = serde_json::to_value(&failed).expect("session serializes");
    assert_eq!(
        json["statusReason"],
        "Attach container 'dev-box' was not found"
    );

    reopened
        .update_status("failed-session", SessionStatus::Idle, None)
        .await
        .expect("status update should succeed");
    let recovered = reopened
        .get_session("failed-session")
        .await
        .expect("session lookup should succeed")
        .expect("session should exist");
    assert_eq!(recovered.status, SessionStatus::Idle);
    assert_eq!(recovered.status_reason, None);
}

#[tokio::test]
async fn get_all_sessions_returns_descending_updated_at_order() {
    let repo = setup_repo().await;

    for (id, updated_at) in [
        ("test-session-1", 1_000),
        ("test-session-2", 2_000),
        ("test-session-3", 3_000),
    ] {
        repo.upsert_session(&build_session(id, updated_at))
            .await
            .expect("session should insert");
    }

    let sessions = repo
        .get_all_sessions()
        .await
        .expect("all sessions should load");

    assert_eq!(
        sessions
            .iter()
            .map(|session| session.id.as_str())
            .collect::<Vec<_>>(),
        vec!["test-session-3", "test-session-2", "test-session-1"]
    );
}

#[tokio::test]
async fn get_all_session_ids_returns_descending_updated_at_order() {
    let repo = setup_repo().await;

    for (id, updated_at) in [
        ("test-session-1", 1_000),
        ("test-session-2", 2_000),
        ("test-session-3", 3_000),
    ] {
        repo.upsert_session(&build_session(id, updated_at))
            .await
            .expect("session should insert");
    }

    let session_ids = repo
        .get_all_session_ids()
        .await
        .expect("all session ids should load");

    assert_eq!(
        session_ids,
        vec!["test-session-3", "test-session-2", "test-session-1"]
    );
}

#[test]
fn session_status_serialization_round_trips() {
    assert_eq!(SessionStatus::Idle.as_str(), "idle");
    assert_eq!(SessionStatus::Busy.as_str(), "busy");
    assert_eq!(SessionStatus::Paused.as_str(), "paused");
    assert_eq!(SessionStatus::Error.as_str(), "error");

    assert_eq!(
        SessionStatus::from_str("idle").unwrap(),
        SessionStatus::Idle
    );
    assert_eq!(
        SessionStatus::from_str("busy").unwrap(),
        SessionStatus::Busy
    );
    assert_eq!(
        SessionStatus::from_str("paused").unwrap(),
        SessionStatus::Paused
    );
    assert_eq!(
        SessionStatus::from_str("error").unwrap(),
        SessionStatus::Error
    );
    assert!(SessionStatus::from_str("invalid").is_err());
}

#[tokio::test]
async fn upsert_session_updates_existing_rows() {
    let repo = setup_repo().await;
    let original = build_session("test-session-update", 1_000);

    repo.upsert_session(&original)
        .await
        .expect("original session should insert");

    let mut updated = build_session("test-session-update", 2_000);
    updated.name = Some("Updated Name".to_string());
    updated.status = SessionStatus::Busy;
    updated.assistant_id = Some("assistant-updated".to_string());

    repo.upsert_session(&updated)
        .await
        .expect("session should upsert");

    let retrieved = repo
        .get_session("test-session-update")
        .await
        .expect("session lookup should succeed")
        .expect("session should exist");

    assert_eq!(retrieved.name.as_deref(), Some("Updated Name"));
    assert_eq!(retrieved.status, SessionStatus::Busy);
    assert_eq!(retrieved.assistant_id.as_deref(), Some("assistant-updated"));
}

#[tokio::test]
async fn delete_session_removes_persisted_row() {
    let repo = setup_repo().await;
    let session = build_session("test-session-delete", 1_000);

    repo.upsert_session(&session)
        .await
        .expect("session should insert");
    assert!(repo
        .get_session("test-session-delete")
        .await
        .expect("lookup should succeed")
        .is_some());

    repo.delete_session("test-session-delete")
        .await
        .expect("delete should succeed");

    assert!(repo
        .get_session("test-session-delete")
        .await
        .expect("lookup should succeed")
        .is_none());
}

#[tokio::test]
async fn toggle_bookmark_persists_boolean_value() {
    let repo = setup_repo().await;
    let session = build_session("test-bookmark", 1_000);

    repo.upsert_session(&session)
        .await
        .expect("session should insert");

    repo.toggle_bookmark("test-bookmark", true)
        .await
        .expect("bookmark should persist");
    assert!(
        repo.get_session("test-bookmark")
            .await
            .expect("lookup should succeed")
            .expect("session should exist")
            .is_bookmarked
    );

    repo.toggle_bookmark("test-bookmark", false)
        .await
        .expect("bookmark clear should persist");
    assert!(
        !repo
            .get_session("test-bookmark")
            .await
            .expect("lookup should succeed")
            .expect("session should exist")
            .is_bookmarked
    );
}

#[tokio::test]
async fn update_name_persists_title_without_touching_updated_at() {
    let repo = setup_repo().await;
    let session = build_session("test-rename", 42_000);

    repo.upsert_session(&session)
        .await
        .expect("session should insert");

    repo.update_name("test-rename", "Renamed Session".to_string())
        .await
        .expect("title update should persist");

    let retrieved = repo
        .get_session("test-rename")
        .await
        .expect("lookup should succeed")
        .expect("session should exist");

    assert_eq!(retrieved.name.as_deref(), Some("Renamed Session"));
    assert_eq!(retrieved.updated_at, session.updated_at);
}

#[tokio::test]
async fn get_session_reads_execution_mode_column() {
    let db = common::setup_test_db_with_migrations().await;
    let repo = SqliteSessionRepository::new(db.clone());

    session::ActiveModel {
        id: Set("legacy-session".to_string()),
        name: Set(Some("Legacy Session".to_string())),
        status: Set("idle".to_string()),
        model: Set("gpt-4".to_string()),
        provider: Set("openai".to_string()),
        assistant_id: Set(None),
        parent_session_id: Set(None),
        lineage_id: Set(None),
        depth: Set(None),
        max_depth: Set(None),
        max_fanout: Set(None),
        org_id: Set(None),
        org_name: Set(None),
        org_root_session_id: Set(None),
        created_at: Set(1_000),
        updated_at: Set(1_000),
        last_viewed_at: Set(None),
        last_message_at: Set(None),
        last_attention_at: Set(None),
        last_attention_reason: Set(None),
        is_bookmarked: Set(false),
        execution_mode: Set("unsafe".to_string()),
        workspace_override: Set(None),
        workspace_isolation: Set("host".to_string()),
        docker_config_json: Set(None),
        docker_container_name: Set(None),
        docker_host_workspace_path: Set(None),
        status_reason: Set(None),
        tool_config_override_json: Set(None),
        forked_from: Set(None),
        last_error: sea_orm::ActiveValue::NotSet,
        last_preflight_token_metrics: sea_orm::ActiveValue::NotSet,
        version: Set(0),
    }
    .insert(&db)
    .await
    .expect("legacy row should insert");

    let retrieved = repo
        .get_session("legacy-session")
        .await
        .expect("session lookup should succeed")
        .expect("session should exist");

    assert_eq!(retrieved.execution_mode, ExecutionMode::Unsafe);
}

#[tokio::test]
async fn get_sessions_by_org_id_returns_sorted_org_sessions() {
    let repo = setup_repo().await;

    let mut session1 = build_session("org-session-1", 1_000);
    session1.org_id = Some("org-alpha".to_string());
    repo.upsert_session(&session1)
        .await
        .expect("insert session1");

    let mut session2 = build_session("org-session-2", 3_000);
    session2.org_id = Some("org-alpha".to_string());
    repo.upsert_session(&session2)
        .await
        .expect("insert session2");

    let mut session_other = build_session("org-session-other", 2_000);
    session_other.org_id = Some("org-beta".to_string());
    repo.upsert_session(&session_other)
        .await
        .expect("insert session_other");

    let alpha_sessions = repo
        .get_sessions_by_org_id("org-alpha")
        .await
        .expect("query org-alpha sessions");

    assert_eq!(alpha_sessions.len(), 2);
    // Ordered by updated_at DESC
    assert_eq!(alpha_sessions[0].id, "org-session-2");
    assert_eq!(alpha_sessions[1].id, "org-session-1");

    let beta_sessions = repo
        .get_sessions_by_org_id("org-beta")
        .await
        .expect("query org-beta sessions");
    assert_eq!(beta_sessions.len(), 1);
    assert_eq!(beta_sessions[0].id, "org-session-other");

    let none_sessions = repo
        .get_sessions_by_org_id("non-existent-org")
        .await
        .expect("query non-existent org");
    assert!(none_sessions.is_empty());
}

/// #3399: a profile database from before this change (every earlier
/// migration) still opens, and this migration adds the column on top of it.
#[tokio::test]
async fn last_error_migration_adds_column_to_a_pre_change_database() {
    let db = common::setup_test_db().await;
    let manager = SchemaManager::new(&db);

    // Simulate the pre-change database: every migration before `last_error`
    // ran. Find it by name — a later migration makes "the last one" wrong.
    let all = Migrator::migrations();
    assert!(all.len() > 1, "expected earlier migrations to exist");
    let last_error = all
        .iter()
        .position(|migration| migration.name().contains("last_error"))
        .expect("the last_error migration must be registered");
    for migration in &all[..last_error] {
        migration.up(&manager).await.expect("earlier migration");
    }
    assert_eq!(
        sessions_column_count(&db, "last_error").await,
        0,
        "the column must not exist before this migration"
    );

    let latest = &all[last_error];
    latest.up(&manager).await.expect("add last_error");
    assert_eq!(sessions_column_count(&db, "last_error").await, 1);

    // Already-migrated databases: the guard makes a re-run a no-op.
    latest.up(&manager).await.expect("idempotent re-run");
    assert_eq!(sessions_column_count(&db, "last_error").await, 1);
}

fn tool_override() -> SessionToolOverride {
    SessionToolOverride {
        builtin_services: Some(vec!["planning".to_string(), "browser".to_string()]),
        mcp_server_ids: Some(vec!["github".to_string()]),
    }
}

/// #3517: the column exists after migrations, the repository round-trips the
/// override, `upsert_session` never clears it, and an explicit `None` clears it.
#[tokio::test]
async fn session_tool_override_round_trip_and_upsert_preservation() {
    let db = common::setup_test_db_with_migrations().await;
    let repo = SqliteSessionRepository::new(db.clone());

    assert_eq!(
        sessions_column_count(&db, "tool_config_override_json").await,
        1,
        "the tool_config_override_json column must exist after migrations"
    );

    let session = build_session("tool-override-roundtrip", 1_000);
    repo.upsert_session(&session).await.expect("insert");
    assert!(
        repo.get_session("tool-override-roundtrip")
            .await
            .expect("load")
            .expect("session")
            .tool_config_override
            .is_none(),
        "a fresh session has no tool override"
    );

    let override_config = tool_override();
    repo.update_session_tool_override("tool-override-roundtrip", Some(&override_config))
        .await
        .expect("store");
    assert_eq!(
        repo.get_session("tool-override-roundtrip")
            .await
            .expect("load")
            .expect("session")
            .tool_config_override,
        Some(override_config.clone())
    );

    // A stale metadata copy must never clear the stored override.
    repo.upsert_session(&session).await.expect("upsert");
    assert_eq!(
        repo.get_session("tool-override-roundtrip")
            .await
            .expect("load")
            .expect("session")
            .tool_config_override,
        Some(override_config)
    );

    // Stored text that is not valid JSON is a hard error, like docker_config.
    db.execute(Statement::from_sql_and_values(
        DatabaseBackend::Sqlite,
        "UPDATE sessions SET tool_config_override_json = ? WHERE id = ?",
        [
            "not-json".to_string().into(),
            "tool-override-roundtrip".to_string().into(),
        ],
    ))
    .await
    .expect("corrupt the column");
    assert!(repo.get_session("tool-override-roundtrip").await.is_err());

    // Clearing is explicit and persists.
    repo.update_session_tool_override("tool-override-roundtrip", None)
        .await
        .expect("clear");
    assert!(repo
        .get_session("tool-override-roundtrip")
        .await
        .expect("load")
        .expect("session")
        .tool_config_override
        .is_none());
}

/// #3517: per-field replacement — a set field replaces the assistant value, an
/// unset field (`None`) leaves it untouched. Both halves survive a round trip.
#[tokio::test]
async fn session_tool_override_keeps_unset_fields_as_none() {
    let repo = setup_repo().await;
    let session = build_session("tool-override-partial", 1_000);
    repo.upsert_session(&session).await.expect("insert");

    let partial = SessionToolOverride {
        builtin_services: None,
        mcp_server_ids: Some(vec!["github".to_string()]),
    };
    repo.update_session_tool_override("tool-override-partial", Some(&partial))
        .await
        .expect("store");

    let stored = repo
        .get_session("tool-override-partial")
        .await
        .expect("load")
        .expect("session")
        .tool_config_override
        .expect("override");
    assert_eq!(stored.builtin_services, None);
    assert_eq!(stored.mcp_server_ids, Some(vec!["github".to_string()]));
}

/// #3517: the migration adds the column only on top of a pre-change database,
/// and both `up` and `down` are idempotent (`column_exists` guards).
#[tokio::test]
async fn tool_override_migration_adds_column_to_a_pre_change_database() {
    let db = common::setup_test_db().await;
    let manager = SchemaManager::new(&db);

    let all = Migrator::migrations();
    let position = all
        .iter()
        .position(|migration| migration.name().contains("tool_config_override"))
        .expect("the tool_config_override migration must be registered");
    for migration in &all[..position] {
        migration.up(&manager).await.expect("earlier migration");
    }
    assert_eq!(
        sessions_column_count(&db, "tool_config_override_json").await,
        0,
        "the column must not exist before this migration"
    );

    let latest = &all[position];
    latest.up(&manager).await.expect("add tool_config_override");
    assert_eq!(
        sessions_column_count(&db, "tool_config_override_json").await,
        1
    );

    latest.up(&manager).await.expect("idempotent re-run");
    assert_eq!(
        sessions_column_count(&db, "tool_config_override_json").await,
        1
    );

    // `down` drops the column, and a second `down` is a no-op (no
    // "no such column" error from the guarded drop).
    latest
        .down(&manager)
        .await
        .expect("drop tool_config_override");
    assert_eq!(
        sessions_column_count(&db, "tool_config_override_json").await,
        0,
        "down must drop the column"
    );

    latest.down(&manager).await.expect("idempotent down re-run");
    assert_eq!(
        sessions_column_count(&db, "tool_config_override_json").await,
        0,
        "a second down must leave the schema unchanged"
    );
}
