//! Tool-config override (#3517; #3688 part of the
//! `session_repository_tests` split): round trips with upsert
//! preservation, per-field replacement (unset fields stay None), and
//! the migration's idempotent up/down. The `tool_override` fixture
//! is local to this part. Test bodies moved verbatim from the former
//! 817-line monolith (#3688).

use super::harness::*;
use crate::common;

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
