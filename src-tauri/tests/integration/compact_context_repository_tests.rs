/// Integration tests for SqliteCompactContextRepository (SP17 compact context persistence).
///
/// Runs via `cargo test --tests` in CI. Requires a parent session row due to the
/// FK constraint on compact_contexts.session_id.
use crate::common;

use sea_orm::{DatabaseConnection, EntityTrait, Set};
use tauri_mcp_agent_lib::entity::session;
use tauri_mcp_agent_lib::repositories::{
    CompactContextRecord, CompactContextRepository, SqliteCompactContextRepository,
};

async fn setup_db() -> (DatabaseConnection, SqliteCompactContextRepository) {
    let db = common::setup_test_db_with_migrations().await;
    let repo = SqliteCompactContextRepository::new(db.clone());
    (db, repo)
}

async fn insert_parent_session(db: &DatabaseConnection, session_id: &str) {
    let model = session::ActiveModel {
        id: Set(session_id.to_string()),
        status: Set("Idle".to_string()),
        model: Set("gpt-4".to_string()),
        provider: Set("openai".to_string()),
        created_at: Set(123456789),
        updated_at: Set(123456789),
        is_bookmarked: Set(false),
        execution_mode: Set("normal".to_string()),
        ..Default::default()
    };
    session::Entity::insert(model)
        .exec(db)
        .await
        .expect("Failed to insert parent session");
}

#[tokio::test]
async fn test_compact_context_crud() {
    let (db, repo) = setup_db().await;
    insert_parent_session(&db, "session-1").await;

    let record = CompactContextRecord {
        id: "cc-1".to_string(),
        session_id: "session-1".to_string(),
        to_id: "msg-10".to_string(),
        condensed_count: Some(10),
        summary: "Test summary".to_string(),
        created_at: 123456789,
    };

    repo.upsert(&record).await.unwrap();

    let retrieved = repo.get_by_session_id("session-1").await.unwrap().unwrap();
    assert_eq!(retrieved.summary, "Test summary");
    assert_eq!(retrieved.condensed_count, Some(10));

    // ON CONFLICT upsert — update summary
    let mut updated = record.clone();
    updated.summary = "Updated summary".to_string();
    repo.upsert(&updated).await.unwrap();

    let retrieved = repo.get_by_session_id("session-1").await.unwrap().unwrap();
    assert_eq!(retrieved.summary, "Updated summary");

    repo.delete_by_session_id("session-1").await.unwrap();
    assert!(repo.get_by_session_id("session-1").await.unwrap().is_none());
}

/// #3866: a second compaction stores a fresh record id for the same
/// session. The upsert must overwrite the row id as well — otherwise a
/// resume reloads the stale id over the in-memory record and the
/// session-context epoch wrongly restarts, invalidating the cached prefix.
#[tokio::test]
async fn test_compact_context_upsert_updates_the_record_id() {
    let (db, repo) = setup_db().await;
    insert_parent_session(&db, "session-rec-1").await;

    let first = CompactContextRecord {
        id: "cc-first".to_string(),
        session_id: "session-rec-1".to_string(),
        to_id: "msg-10".to_string(),
        condensed_count: Some(10),
        summary: "First compaction".to_string(),
        created_at: 123456789,
    };
    repo.upsert(&first).await.unwrap();
    let retrieved = repo
        .get_by_session_id("session-rec-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retrieved.id, "cc-first");

    // Second compaction: new UUID, same session_id (#3866).
    let second = CompactContextRecord {
        id: "cc-second".to_string(),
        session_id: "session-rec-1".to_string(),
        to_id: "msg-20".to_string(),
        condensed_count: Some(20),
        summary: "Second compaction".to_string(),
        created_at: 223456789,
    };
    repo.upsert(&second).await.unwrap();

    let retrieved = repo
        .get_by_session_id("session-rec-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        retrieved.id, "cc-second",
        "the upsert must persist the new record id"
    );
    assert_eq!(retrieved.to_id, "msg-20");
    assert_eq!(retrieved.summary, "Second compaction");
}

#[tokio::test]
async fn test_compact_context_not_found() {
    let (_db, repo) = setup_db().await;
    assert!(repo
        .get_by_session_id("nonexistent")
        .await
        .unwrap()
        .is_none());
}
