//! Session column extensions (#3688 part of the
//! `session_repository_tests` split): the last_error (#3399) and
//! last_preflight_token_metrics columns - repository round trips,
//! clear/guard behavior, and the migration adding the column on top
//! of a pre-change database. The `preflight_metrics` fixture is local
//! to this part. Test bodies moved verbatim from the former 817-line
//! monolith (#3688).

use super::harness::*;
use crate::common;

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
