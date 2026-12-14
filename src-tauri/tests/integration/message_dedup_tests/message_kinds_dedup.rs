use crate::common;
use std::collections::HashMap;
use std::sync::Arc;
use tauri_mcp_agent_lib::agent::events::AgentEventDispatcher;
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::models::chat::Message;
use tauri_mcp_agent_lib::repositories::{
    SessionRepository, SqliteMessageRepository, SqliteSessionRepository,
};
use tauri_mcp_agent_lib::services::MessageService;
use tokio::sync::RwLock;

use super::harness::{
    build_agent_session, build_assistant_message_with_thinking,
    build_assistant_message_with_tool_calls, build_session_metadata, NoopDispatcher,
};

fn build_tool_message(session_id: &str, id: &str, tool_call_id: &str, text: &str) -> Message {
    Message {
        id: id.to_string(),
        session_id: session_id.to_string(),
        role: "tool".to_string(),
        content: vec![MCPContent::Text {
            text: text.to_string(),
        }],
        tool_calls: None,
        tool_call_id: Some(tool_call_id.to_string()),
        is_streaming: Some(false),
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage: None,
        prompt_tokens: None,
        created_at: chrono::Utc::now().timestamp_millis(),
        updated_at: chrono::Utc::now().timestamp_millis(),
        source: None,
        error: None,
        metadata: None,
    }
}

#[tokio::test]
async fn test_tool_message_deduplication() {
    let db = common::setup_test_db_with_migrations().await;
    let _message_repo = SqliteMessageRepository::new(db.clone());
    let session_repo = SqliteSessionRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(
        tauri_mcp_agent_lib::repositories::SqlitePendingQueueRepository::new(db.clone()),
    );
    tauri_mcp_agent_lib::set_session_repository(session_repo.clone());

    let session_id = "test-session-tool-dedup";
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

    // 1. Inject first tool message (call_1, output: "Success")
    let tool_msg1 = build_tool_message(session_id, "tool-1", "call_1", "Success");
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![tool_msg1.clone()],
        true,
    )
    .await
    .expect("inject tool_msg1 succeeds");

    // 2. Inject duplicate tool message (same tool_call_id, same content) -> should be deduplicated (ignored)
    let tool_msg2 = build_tool_message(session_id, "tool-2", "call_1", "Success");
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![tool_msg2.clone()],
        true,
    )
    .await
    .expect("inject tool_msg2 succeeds");

    {
        let sessions = active_sessions.read().await;
        let session = sessions.get(session_id).expect("session exists");
        let cached_msgs = session.messages.read().await;
        // Should only contain the first message because the second one is a duplicate
        assert_eq!(cached_msgs.len(), 1);
        assert_eq!(cached_msgs[0].id, "tool-1");
    }

    // 3. Different tool_call_id with same content must be kept (each call needs its own result)
    let tool_msg3 = build_tool_message(session_id, "tool-3", "call_2", "Success");
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![tool_msg3.clone()],
        true,
    )
    .await
    .expect("inject tool_msg3 succeeds");

    {
        let sessions = active_sessions.read().await;
        let session = sessions.get(session_id).expect("session exists");
        let cached_msgs = session.messages.read().await;
        assert_eq!(cached_msgs.len(), 2);
        assert_eq!(cached_msgs[0].id, "tool-1");
        assert_eq!(cached_msgs[1].id, "tool-3");
    }

    // 4. Inject tool message with different content -> should NOT be deduplicated
    let tool_msg4 = build_tool_message(session_id, "tool-4", "call_3", "Different Success");
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![tool_msg4.clone()],
        true,
    )
    .await
    .expect("inject tool_msg4 succeeds");

    {
        let sessions = active_sessions.read().await;
        let session = sessions.get(session_id).expect("session exists");
        let cached_msgs = session.messages.read().await;
        assert_eq!(cached_msgs.len(), 3);
        assert_eq!(cached_msgs[0].id, "tool-1");
        assert_eq!(cached_msgs[1].id, "tool-3");
        assert_eq!(cached_msgs[2].id, "tool-4");
    }
}

#[tokio::test]
async fn test_assistant_message_deduplication() {
    let db = common::setup_test_db_with_migrations().await;
    let _message_repo = SqliteMessageRepository::new(db.clone());
    let session_repo = SqliteSessionRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(
        tauri_mcp_agent_lib::repositories::SqlitePendingQueueRepository::new(db.clone()),
    );
    tauri_mcp_agent_lib::set_session_repository(session_repo.clone());

    let session_id = "test-session-assistant-dedup";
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

    use tauri_mcp_agent_lib::agent::types::{ToolCall, ToolCallFunction};

    // 1. Test thinking-based deduplication
    let msg1 = build_assistant_message_with_thinking(
        session_id,
        "ast-1",
        "I should run list_dir",
        "running list_dir",
    );
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![msg1],
        true,
    )
    .await
    .expect("inject ast-1 succeeds");

    // Same thinking + same text -> should be deduplicated
    let msg2 = build_assistant_message_with_thinking(
        session_id,
        "ast-2",
        "I should run list_dir",
        "running list_dir",
    );
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![msg2],
        true,
    )
    .await
    .expect("inject ast-2 succeeds");

    {
        let sessions = active_sessions.read().await;
        let session = sessions.get(session_id).expect("session exists");
        let cached_msgs = session.messages.read().await;
        assert_eq!(cached_msgs.len(), 1);
        assert_eq!(cached_msgs[0].id, "ast-1");
    }

    // Different thinking -> should NOT be deduplicated
    let msg3 = build_assistant_message_with_thinking(
        session_id,
        "ast-3",
        "Actually I should run grep",
        "running list_dir",
    );
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![msg3],
        true,
    )
    .await
    .expect("inject ast-3 succeeds");

    {
        let sessions = active_sessions.read().await;
        let session = sessions.get(session_id).expect("session exists");
        let cached_msgs = session.messages.read().await;
        assert_eq!(cached_msgs.len(), 2);
        assert_eq!(cached_msgs[1].id, "ast-3");
    }

    // 2. Test tool_calls-based deduplication
    let tc1 = ToolCall {
        id: "call_1".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "list_dir".to_string(),
            arguments: r#"{"path": "/home"}"#.to_string(),
        },
    };
    let msg4 = build_assistant_message_with_tool_calls(session_id, "ast-4", vec![tc1.clone()]);
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![msg4],
        true,
    )
    .await
    .expect("inject ast-4 succeeds");

    // Same tool_call name + arguments -> should be deduplicated
    let tc2 = ToolCall {
        id: "call_2".to_string(), // different ID, but same function details
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "list_dir".to_string(),
            arguments: r#"{"path": "/home"}"#.to_string(),
        },
    };
    let msg5 = build_assistant_message_with_tool_calls(session_id, "ast-5", vec![tc2]);
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![msg5],
        true,
    )
    .await
    .expect("inject ast-5 succeeds");

    {
        let sessions = active_sessions.read().await;
        let session = sessions.get(session_id).expect("session exists");
        let cached_msgs = session.messages.read().await;
        // Total should be 3: ast-1, ast-3, ast-4 (ast-5 was deduped)
        assert_eq!(cached_msgs.len(), 3);
        assert_eq!(cached_msgs[2].id, "ast-4");
    }

    // Different tool_call arguments -> should NOT be deduplicated
    let tc3 = ToolCall {
        id: "call_3".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "list_dir".to_string(),
            arguments: r#"{"path": "/var"}"#.to_string(),
        },
    };
    let msg6 = build_assistant_message_with_tool_calls(session_id, "ast-6", vec![tc3]);
    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![msg6],
        true,
    )
    .await
    .expect("inject ast-6 succeeds");

    {
        let sessions = active_sessions.read().await;
        let session = sessions.get(session_id).expect("session exists");
        let cached_msgs = session.messages.read().await;
        assert_eq!(cached_msgs.len(), 4);
        assert_eq!(cached_msgs[3].id, "ast-6");
    }
}

#[tokio::test]
async fn test_batch_message_deduplication() {
    let db = common::setup_test_db_with_migrations().await;
    let _message_repo = SqliteMessageRepository::new(db.clone());
    let session_repo = SqliteSessionRepository::new(db.clone());

    tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
    tauri_mcp_agent_lib::set_pending_queue_repository(
        tauri_mcp_agent_lib::repositories::SqlitePendingQueueRepository::new(db.clone()),
    );
    tauri_mcp_agent_lib::set_session_repository(session_repo.clone());

    let session_id = "test-session-batch-dedup";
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

    // Inject multiple tool messages in a single batch.
    // Consecutive same tool_call_id+content is dropped; distinct call ids with same text are kept.
    let tool_msg1 = build_tool_message(session_id, "tool-1", "call_1", "Success");
    let tool_msg1_dup = build_tool_message(session_id, "tool-1-dup", "call_1", "Success");
    let tool_msg2 = build_tool_message(session_id, "tool-2", "call_2", "Success");
    let tool_msg3 = build_tool_message(session_id, "tool-3", "call_3", "Different Success");

    MessageService::inject_messages_to_session(
        &active_sessions,
        dispatcher.as_ref(),
        session_id,
        vec![tool_msg1, tool_msg1_dup, tool_msg2, tool_msg3],
        true,
    )
    .await
    .expect("batch injection succeeds");

    {
        let sessions = active_sessions.read().await;
        let session = sessions.get(session_id).expect("session exists");
        let cached_msgs = session.messages.read().await;
        assert_eq!(cached_msgs.len(), 3);
        assert_eq!(cached_msgs[0].id, "tool-1");
        assert_eq!(cached_msgs[1].id, "tool-2");
        assert_eq!(cached_msgs[2].id, "tool-3");
    }
}
