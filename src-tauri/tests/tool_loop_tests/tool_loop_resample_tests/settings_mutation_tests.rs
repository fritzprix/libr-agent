//! Experimental settings-mutation tests (#3679), extracted unchanged from the
//! `tool_loop_resample_tests` root. Settings-mutation cases (`legacy`,
//! `max_retries=0`) run only on non-Windows targets because the full
//! DB/migration harness hits STATUS_ENTRYPOINT_NOT_FOUND in this test binary
//! on Windows.

// The extracted body keeps its own imports (sea_orm, migration, settings
// repo); only the root-provided items it lost with `use super::*;` are
// re-imported here.
use super::fixtures::{
    ensure_active_sessions, run_preprocess, test_message, test_tool_call, TEST_GUARD,
};
use tauri_mcp_agent_lib::models::chat::Message;

use std::sync::atomic::{AtomicU64, Ordering};

use sea_orm::{ConnectionTrait, Database, DatabaseBackend, Statement};
use sea_orm_migration::MigratorTrait;
use tauri_mcp_agent_lib::migration::Migrator;
use tauri_mcp_agent_lib::repositories::{SettingsRepository, SqliteSettingsRepository};
use tauri_mcp_agent_lib::{reset_state, set_settings_repository};

static TEST_DB_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Fresh migrated DB per call.
///
/// Do not reuse a OnceCell-backed in-memory pool across tests: sqlx may close the
/// idle connection and SQLite then destroys the shared-memory database, leaving
/// later tests with `no such table: settings`.
async fn install_experimental_settings(experimental: serde_json::Value) {
    reset_state();
    tauri_mcp_agent_lib::lifecycle::database::register_sqlite_vec();

    let db_id = TEST_DB_COUNTER.fetch_add(1, Ordering::Relaxed);
    let database_url = format!("sqlite::file:tool_loop_resample_{db_id}?mode=memory&cache=shared");
    let mut opt = sea_orm::ConnectOptions::new(database_url);
    opt.max_connections(1)
        .min_connections(1)
        .sqlx_logging(false);
    let db = Database::connect(opt)
        .await
        .expect("Failed to create in-memory database");
    db.execute(Statement::from_string(
        DatabaseBackend::Sqlite,
        "PRAGMA foreign_keys = ON".to_string(),
    ))
    .await
    .expect("Failed to enable SQLite foreign_keys");
    Migrator::up(&db, None)
        .await
        .expect("Migrations should run");

    let repo = SqliteSettingsRepository::new(db);
    set_settings_repository(repo.clone());
    repo.set("experimentalSettings", experimental)
        .await
        .expect("set experimentalSettings");
}

fn repeated_error_history(repeated_args: &str, repeated_error: &str) -> Vec<Message> {
    vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(vec![test_tool_call(
                "tc-1",
                "workspace__readFile",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-1",
            "tool",
            None,
            Some("tc-1"),
            Some(serde_json::json!({ "toolError": true })),
            repeated_error,
            Some(true),
        ),
        test_message(
            "assistant-2",
            "assistant",
            Some(vec![test_tool_call(
                "tc-2",
                "workspace__readFile",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-2",
            "tool",
            None,
            Some("tc-2"),
            Some(serde_json::json!({ "toolError": true })),
            repeated_error,
            Some(true),
        ),
    ]
}

#[tokio::test]
async fn legacy_guidance_enabled_skips_resample_decision() {
    let _guard = TEST_GUARD.lock().await;
    install_experimental_settings(serde_json::json!({
        "toolLoopRecoveryPolicy": "legacyGuidance",
        "toolLoopMaxResampleRetries": 2,
        "inlineAudioAttachment": true
    }))
    .await;

    let session_id = "tool-loop-legacy-guidance-session";
    let repeated_args = r#"{"path":"src/main.ts"}"#;
    let repeated_error = "Error: file not found";

    let active_sessions = ensure_active_sessions();
    let (preprocess_result, _) = run_preprocess(
        &active_sessions,
        session_id,
        repeated_error_history(repeated_args, repeated_error),
        vec![test_tool_call("tc-3", "workspace__readFile", repeated_args)],
    )
    .await;

    assert!(preprocess_result.tool_loop_resample.is_none());
    assert!(!preprocess_result.loop_prevention_short_circuits.is_empty());

    // Drop global settings so later default-policy tests are not poisoned.
    reset_state();
}

#[tokio::test]
async fn legacy_boolean_key_still_enables_legacy_guidance() {
    let _guard = TEST_GUARD.lock().await;
    // Read-compat for pre-canonicalize DB blobs.
    install_experimental_settings(serde_json::json!({
        "toolLoopLegacyGuidanceEnabled": true,
        "toolLoopMaxResampleRetries": 2,
        "inlineAudioAttachment": true
    }))
    .await;

    let session_id = "tool-loop-legacy-boolean-compat-session";
    let repeated_args = r#"{"path":"src/main.ts"}"#;
    let repeated_error = "Error: file not found";

    let active_sessions = ensure_active_sessions();
    let (preprocess_result, _) = run_preprocess(
        &active_sessions,
        session_id,
        repeated_error_history(repeated_args, repeated_error),
        vec![test_tool_call("tc-3", "workspace__readFile", repeated_args)],
    )
    .await;

    assert!(preprocess_result.tool_loop_resample.is_none());
    assert!(!preprocess_result.loop_prevention_short_circuits.is_empty());

    reset_state();
}

#[tokio::test]
async fn zero_resample_retries_promotes_to_hard_break_at_threshold() {
    let _guard = TEST_GUARD.lock().await;
    install_experimental_settings(serde_json::json!({
        "toolLoopRecoveryPolicy": "resampleThenBreak",
        "toolLoopMaxResampleRetries": 0,
        "inlineAudioAttachment": true
    }))
    .await;

    let session_id = "tool-loop-zero-resample-session";
    let repeated_args = r#"{"path":"src/main.ts"}"#;
    let repeated_error = "Error: file not found";

    let active_sessions = ensure_active_sessions();
    let (preprocess_result, _) = run_preprocess(
        &active_sessions,
        session_id,
        repeated_error_history(repeated_args, repeated_error),
        vec![test_tool_call("tc-3", "workspace__readFile", repeated_args)],
    )
    .await;

    assert!(preprocess_result.tool_loop_resample.is_none());
    assert!(preprocess_result.forced_stop.is_some());

    reset_state();
}
