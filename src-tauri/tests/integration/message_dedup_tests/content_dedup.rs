use crate::common;
use std::collections::HashMap;
use std::sync::Arc;
use tauri_mcp_agent_lib::agent::events::AgentEventDispatcher;
use tauri_mcp_agent_lib::repositories::{
    MessageRepository, SessionRepository, SqliteMessageRepository, SqliteSessionRepository,
};
use tauri_mcp_agent_lib::services::MessageService;
use tokio::sync::RwLock;

use super::harness::{
    build_agent_session, build_session_metadata, build_user_message, NoopDispatcher,
};

#[tokio::test]
async fn test_content_dedup_same_text() {
    let db = common::setup_test_db_with_migrations().await;
    let message_repo = SqliteMessageRepository::new(db.clone());
    let session_repo = SqliteSessionRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(
        tauri_mcp_agent_lib::repositories::SqlitePendingQueueRepository::new(db.clone()),
    );
    tauri_mcp_agent_lib::set_session_repository(session_repo.clone());

    let session_id = "test-session-dedup-1";
    session_repo
        .upsert_session(&build_session_metadata(session_id))
        .await
        .expect("session created");

    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    active_sessions
        .write()
        .await
        .insert(session_id.to_string(), build_agent_session(session_id));

    let dispatcher: Arc<dyn AgentEventDispatcher> = Arc::new(NoopDispatcher);

    // 1. First message injection
    let msg1 = build_user_message(session_id, "msg-1", "Hello Antigravity");

    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![msg1.clone()],
        true,
    )
    .await
    .expect("inject 1 succeeds");

    // 2. Inject duplicate message
    let msg2 = build_user_message(session_id, "msg-2", "Hello Antigravity");
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![msg2.clone()],
        true,
    )
    .await
    .expect("inject 2 succeeds");

    // Check memory cache: msg-1 should be popped and only msg-2 should remain
    let sessions = active_sessions.read().await;
    let session = sessions.get(session_id).expect("session exists");
    let cached_msgs = session.messages.read().await;

    assert_eq!(cached_msgs.len(), 1);
    assert_eq!(cached_msgs[0].id, "msg-2");

    // Check DB: Since Phase 3 (orphan DB cleanup) is cut, both msg-1 and msg-2 should remain in DB.
    let db_msgs = message_repo
        .get_messages_by_session(session_id, 10)
        .await
        .expect("db load");
    assert_eq!(db_msgs.len(), 2);
}

#[tokio::test]
async fn test_content_dedup_different_text() {
    let db = common::setup_test_db_with_migrations().await;
    let message_repo = SqliteMessageRepository::new(db.clone());
    let session_repo = SqliteSessionRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(
        tauri_mcp_agent_lib::repositories::SqlitePendingQueueRepository::new(db.clone()),
    );
    tauri_mcp_agent_lib::set_session_repository(session_repo.clone());

    let session_id = "test-session-dedup-2";
    session_repo
        .upsert_session(&build_session_metadata(session_id))
        .await
        .expect("session created");

    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    active_sessions
        .write()
        .await
        .insert(session_id.to_string(), build_agent_session(session_id));

    let dispatcher: Arc<dyn AgentEventDispatcher> = Arc::new(NoopDispatcher);

    let msg1 = build_user_message(session_id, "msg-1", "First message");
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![msg1],
        true,
    )
    .await
    .expect("inject 1 succeeds");

    let msg2 = build_user_message(session_id, "msg-2", "Second message");
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![msg2],
        true,
    )
    .await
    .expect("inject 2 succeeds");

    // Both should exist since their content is different
    let sessions = active_sessions.read().await;
    let session = sessions.get(session_id).expect("session exists");
    let cached_msgs = session.messages.read().await;

    assert_eq!(cached_msgs.len(), 2);
    assert_eq!(cached_msgs[0].id, "msg-1");
    assert_eq!(cached_msgs[1].id, "msg-2");

    let db_msgs = message_repo
        .get_messages_by_session(session_id, 10)
        .await
        .expect("db load");
    assert_eq!(db_msgs.len(), 2);
}

#[tokio::test]
async fn test_content_dedup_rich_content_different() {
    let db = common::setup_test_db_with_migrations().await;
    let _message_repo = SqliteMessageRepository::new(db.clone());
    let session_repo = SqliteSessionRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(
        tauri_mcp_agent_lib::repositories::SqlitePendingQueueRepository::new(db.clone()),
    );
    tauri_mcp_agent_lib::set_session_repository(session_repo.clone());

    let session_id = "test-session-dedup-3";
    session_repo
        .upsert_session(&build_session_metadata(session_id))
        .await
        .expect("session created");

    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    active_sessions
        .write()
        .await
        .insert(session_id.to_string(), build_agent_session(session_id));

    let dispatcher: Arc<dyn AgentEventDispatcher> = Arc::new(NoopDispatcher);

    // msg1 has attachments, msg2 does not
    let mut msg1 = build_user_message(session_id, "msg-1", "Same text");
    msg1.attachments = Some(serde_json::json!({"file": "a.txt"}));

    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![msg1],
        true,
    )
    .await
    .expect("inject 1 succeeds");

    let msg2 = build_user_message(session_id, "msg-2", "Same text");
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![msg2],
        true,
    )
    .await
    .expect("inject 2 succeeds");

    // Deduplication should NOT occur because attachments differ
    let sessions = active_sessions.read().await;
    let session = sessions.get(session_id).expect("session exists");
    let cached_msgs = session.messages.read().await;

    assert_eq!(cached_msgs.len(), 2);
    assert_eq!(cached_msgs[0].id, "msg-1");
    assert_eq!(cached_msgs[1].id, "msg-2");
}
