use crate::common;
use std::collections::HashMap;
use std::sync::Arc;
use tauri_mcp_agent_lib::agent::state::ClaimScope;
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::repositories::{
    MessageRepository, PendingQueueRepository, SessionRepository, SqliteMessageRepository,
    SqlitePendingQueueRepository, SqliteSessionRepository,
};
use tokio::sync::RwLock;

use super::harness::{
    build_agent_session, build_session_metadata, build_user_message, build_user_message_with_text,
    NoopDispatcher,
};

#[tokio::test]
async fn claim_all_pending_messages_promotes_every_queued_prompt_in_one_turn() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let message_repo = SqliteMessageRepository::new(db.clone());
    let queue_repo = SqlitePendingQueueRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(SqlitePendingQueueRepository::new(
        db.clone(),
    ));
    tauri_mcp_agent_lib::set_session_repository(session_repo.clone());

    let session_id = format!("claim-all-pending-{}", uuid::Uuid::new_v4());
    session_repo
        .upsert_session(&build_session_metadata(&session_id))
        .await
        .expect("session should be created");

    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    active_sessions
        .write()
        .await
        .insert(session_id.clone(), build_agent_session(&session_id));

    let msg_a = build_user_message_with_text(&session_id, "msg-a", 1_000, "first");
    let msg_b = build_user_message_with_text(&session_id, "msg-b", 2_000, "second");
    let msg_c = build_user_message_with_text(&session_id, "msg-c", 3_000, "third");

    for msg in [&msg_a, &msg_b, &msg_c] {
        tauri_mcp_agent_lib::agent::pending_queue::enqueue_pending_user_message(
            &active_sessions,
            &NoopDispatcher,
            &session_id,
            msg,
        )
        .await
        .expect("enqueue should succeed");
    }

    let pending_before = tauri_mcp_agent_lib::agent::pending_queue::list_pending_messages(
        &active_sessions,
        &session_id,
    )
    .await
    .expect("list pending before claim");
    assert_eq!(pending_before.len(), 3);

    let claimed = tauri_mcp_agent_lib::agent::pending_queue::claim_all_pending_messages(
        &active_sessions,
        &NoopDispatcher,
        &session_id,
        ClaimScope::All,
    )
    .await
    .expect("claim all should succeed");

    assert_eq!(
        claimed.len(),
        1,
        "multiple pending messages should merge into 1 single user message"
    );
    assert_eq!(claimed[0].id, "msg-a");

    let merged_text = match &claimed[0].content[0] {
        tauri_mcp_agent_lib::mcp::types::MCPContent::Text { text, .. } => text.as_str(),
        _ => panic!("Expected text content"),
    };
    assert_eq!(merged_text, "first\n\n---\n\nsecond\n\n---\n\nthird");

    let pending_after = tauri_mcp_agent_lib::agent::pending_queue::list_pending_messages(
        &active_sessions,
        &session_id,
    )
    .await
    .expect("list pending after claim");
    assert!(pending_after.is_empty());

    let cached_ids: Vec<String> = active_sessions
        .read()
        .await
        .get(&session_id)
        .expect("session should exist")
        .messages
        .read()
        .await
        .iter()
        .map(|msg| msg.id.clone())
        .collect();
    assert_eq!(cached_ids, vec!["msg-a"]);

    let index_after = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("index list after claim");
    assert!(index_after.is_empty());

    let msg_a_rows = message_repo
        .get_by_ids(vec!["msg-a".to_string()])
        .await
        .expect("merged message msg-a should exist in DB");
    assert_eq!(msg_a_rows.len(), 1);

    for msg_id in ["msg-b", "msg-c"] {
        let rows = message_repo
            .get_by_ids(vec![msg_id.to_string()])
            .await
            .expect("query DB for deleted message");
        assert!(
            rows.is_empty(),
            "absorbed message {msg_id} should be deleted from DB"
        );
    }
}

#[tokio::test]
async fn claim_all_pending_messages_caps_batch_and_leaves_fifo_remainder() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());
    let message_repo = SqliteMessageRepository::new(db.clone());
    let queue_repo = SqlitePendingQueueRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(SqlitePendingQueueRepository::new(
        db.clone(),
    ));
    tauri_mcp_agent_lib::set_session_repository(session_repo.clone());

    let session_id = format!("claim-cap-pending-{}", uuid::Uuid::new_v4());
    session_repo
        .upsert_session(&build_session_metadata(&session_id))
        .await
        .expect("session should be created");

    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    active_sessions
        .write()
        .await
        .insert(session_id.clone(), build_agent_session(&session_id));

    let batch_cap = tauri_mcp_agent_lib::agent::pending_queue::MAX_PENDING_CLAIM_BATCH;
    let total = batch_cap + 2;
    for i in 0..total {
        let msg = build_user_message_with_text(
            &session_id,
            &format!("cap-msg-{i}"),
            1_000 + i as i64,
            &format!("text-{i}"),
        );
        tauri_mcp_agent_lib::agent::pending_queue::enqueue_pending_user_message(
            &active_sessions,
            &NoopDispatcher,
            &session_id,
            &msg,
        )
        .await
        .expect("enqueue should succeed");
    }

    let claimed = tauri_mcp_agent_lib::agent::pending_queue::claim_all_pending_messages(
        &active_sessions,
        &NoopDispatcher,
        &session_id,
        ClaimScope::All,
    )
    .await
    .expect("claim all should succeed");

    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].id, "cap-msg-0");

    let pending_after = tauri_mcp_agent_lib::agent::pending_queue::list_pending_messages(
        &active_sessions,
        &session_id,
    )
    .await
    .expect("list pending after capped claim");
    assert_eq!(pending_after.len(), 2);
    assert_eq!(pending_after[0].message.id, format!("cap-msg-{batch_cap}"));
    assert_eq!(
        pending_after[1].message.id,
        format!("cap-msg-{}", batch_cap + 1)
    );

    let index_after = queue_repo
        .list_by_session(&session_id)
        .await
        .expect("index after capped claim");
    assert_eq!(index_after.len(), 2);

    // Merged keeper preserved in DB; absorbed messages deleted; remainder preserved.
    let keeper = message_repo
        .get_by_ids(vec!["cap-msg-0".to_string()])
        .await
        .expect("keeper lookup");
    assert_eq!(keeper.len(), 1);
    let absorbed = message_repo
        .get_by_ids(vec!["cap-msg-1".to_string()])
        .await
        .expect("absorbed lookup");
    assert!(
        absorbed.is_empty(),
        "absorbed message cap-msg-1 should be deleted from DB"
    );
    let remainder = message_repo
        .get_by_ids(vec![format!("cap-msg-{batch_cap}")])
        .await
        .expect("remainder lookup");
    assert_eq!(
        remainder.len(),
        1,
        "unclaimed remainder message should remain in DB"
    );
}

#[test]
fn merge_user_message_contents_uses_shared_separator() {
    use tauri_mcp_agent_lib::agent::message_merge::{
        merge_user_message_contents, USER_MESSAGE_MERGE_SEPARATOR,
    };

    let session_id = "merge-sep";
    let a = build_user_message_with_text(session_id, "a", 1, "one");
    let b = build_user_message_with_text(session_id, "b", 2, "two");
    let merged = merge_user_message_contents(&[a, b]);
    match &merged[0] {
        MCPContent::Text { text, .. } => {
            assert_eq!(text, &format!("one{USER_MESSAGE_MERGE_SEPARATOR}two"));
        }
        _ => panic!("expected text"),
    }
}

#[tokio::test]
async fn claim_all_pending_messages_preserves_non_user_messages_without_merging() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(SqlitePendingQueueRepository::new(
        db.clone(),
    ));
    tauri_mcp_agent_lib::set_session_repository(session_repo.clone());

    let session_id = format!("non-user-claim-{}", uuid::Uuid::new_v4());
    session_repo
        .upsert_session(&build_session_metadata(&session_id))
        .await
        .expect("session should be created");

    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    active_sessions
        .write()
        .await
        .insert(session_id.clone(), build_agent_session(&session_id));

    let mut tool_call_msg = build_user_message(&session_id, "tool-call-1", 1_000);
    tool_call_msg.role = "assistant".to_string();
    tool_call_msg.content = vec![];

    let mut tool_result_msg = build_user_message(&session_id, "tool-result-1", 2_000);
    tool_result_msg.role = "tool".to_string();
    tool_result_msg.tool_call_id = Some("call-1".to_string());
    tool_result_msg.content = vec![MCPContent::Text {
        text: "imported successfully".to_string(),
    }];

    for msg in [&tool_call_msg, &tool_result_msg] {
        tauri_mcp_agent_lib::agent::pending_queue::enqueue_pending_user_message(
            &active_sessions,
            &NoopDispatcher,
            &session_id,
            msg,
        )
        .await
        .expect("enqueue should succeed");
    }

    let claimed = tauri_mcp_agent_lib::agent::pending_queue::claim_all_pending_messages(
        &active_sessions,
        &NoopDispatcher,
        &session_id,
        ClaimScope::All,
    )
    .await
    .expect("claim all should succeed");

    assert_eq!(
        claimed.len(),
        2,
        "non-user messages must not be merged and both must survive"
    );
    assert_eq!(claimed[0].id, "tool-call-1");
    assert_eq!(claimed[0].role, "assistant");
    assert_eq!(claimed[1].id, "tool-result-1");
    assert_eq!(claimed[1].role, "tool");
}

#[tokio::test]
async fn claim_all_pending_messages_merges_consecutive_user_messages_in_mixed_batch() {
    let db = common::setup_test_db_with_migrations().await;
    let session_repo = SqliteSessionRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(SqlitePendingQueueRepository::new(
        db.clone(),
    ));
    tauri_mcp_agent_lib::set_session_repository(session_repo.clone());

    let session_id = format!("mixed-batch-{}", uuid::Uuid::new_v4());
    session_repo
        .upsert_session(&build_session_metadata(&session_id))
        .await
        .expect("session should be created");

    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    active_sessions
        .write()
        .await
        .insert(session_id.clone(), build_agent_session(&session_id));

    let user_1 = build_user_message_with_text(&session_id, "user-1", 1_000, "hello");
    let user_2 = build_user_message_with_text(&session_id, "user-2", 2_000, "world");

    let mut tool_msg = build_user_message(&session_id, "tool-1", 3_000);
    tool_msg.role = "tool".to_string();
    tool_msg.content = vec![MCPContent::Text {
        text: "tool output".to_string(),
    }];

    for msg in [&user_1, &user_2, &tool_msg] {
        tauri_mcp_agent_lib::agent::pending_queue::enqueue_pending_user_message(
            &active_sessions,
            &NoopDispatcher,
            &session_id,
            msg,
        )
        .await
        .expect("enqueue should succeed");
    }

    let claimed = tauri_mcp_agent_lib::agent::pending_queue::claim_all_pending_messages(
        &active_sessions,
        &NoopDispatcher,
        &session_id,
        ClaimScope::All,
    )
    .await
    .expect("claim all should succeed");

    // user_1 and user_2 should be merged into 1, and tool_1 should be kept individually -> total 2
    assert_eq!(
        claimed.len(),
        2,
        "consecutive user messages merged, tool message separate"
    );
    assert_eq!(claimed[0].id, "user-1");
    assert_eq!(claimed[0].role, "user");
    let merged_text = match &claimed[0].content[0] {
        tauri_mcp_agent_lib::mcp::types::MCPContent::Text { text, .. } => text.as_str(),
        _ => panic!("Expected text content"),
    };
    assert_eq!(merged_text, "hello\n\n---\n\nworld");

    assert_eq!(claimed[1].id, "tool-1");
    assert_eq!(claimed[1].role, "tool");
}
