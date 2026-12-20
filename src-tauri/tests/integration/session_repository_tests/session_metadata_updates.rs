//! Status and metadata updates (#3688 part of the
//! `session_repository_tests` split): status timestamp bump, status
//! reason storage/clearing, bookmark toggle, rename without touching
//! updated_at, and SessionStatus string serialization. Test bodies
//! moved verbatim from the former 817-line monolith (#3688).

use super::harness::*;
use crate::common;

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
