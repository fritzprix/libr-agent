//! Listing and ordering queries (#3688 part of the
//! `session_repository_tests` split): get_all_sessions /
//! get_all_session_ids descending order, org-scoped sessions, and
//! reading the execution_mode column from a legacy row. Test bodies
//! moved verbatim from the former 817-line monolith (#3688).

use super::harness::*;
use crate::common;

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
        remote_node_id: Set(None),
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
