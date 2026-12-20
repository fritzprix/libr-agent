//! Session row CRUD (#3688 part of the
//! `session_repository_tests` split): create/read via upsert +
//! get_session, upsert overwriting an existing row, and delete
//! removing the persisted row. Test bodies moved verbatim from the
//! former 817-line monolith (#3688).

use super::harness::*;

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
