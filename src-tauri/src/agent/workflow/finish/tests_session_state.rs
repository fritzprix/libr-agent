//! Session-state helper tests for the workflow `finish` module (#3678),
//! extracted from `tests.rs` unchanged: pending-event queue scans and the
//! assistant-message cache.

use super::persist::latest_assistant_message_from_cache;
use super::tests_fixtures::build_session;
use super::*;
use crate::agent::state::PendingEvent;
use crate::models::pending::PendingTier;
use std::sync::Arc;

#[tokio::test]
async fn session_has_pending_events_is_false_when_queue_empty() {
    let sessions = Arc::new(RwLock::new(HashMap::from([(
        "sess-1".to_string(),
        build_session("sess-1"),
    )])));

    assert!(!session_has_pending_events(&sessions, "sess-1").await);
}

#[tokio::test]
async fn session_has_pending_events_is_true_when_queue_has_messages() {
    let session = build_session("sess-2");
    session
        .pending_events
        .write()
        .await
        .add(PendingEvent::Message {
            id: "msg-1".to_string(),
            tier: PendingTier::Idle,
        });

    let sessions = Arc::new(RwLock::new(HashMap::from([(
        "sess-2".to_string(),
        session,
    )])));

    assert!(session_has_pending_events(&sessions, "sess-2").await);
}

#[test]
fn latest_assistant_message_from_cache_returns_newest_assistant() {
    use crate::mcp::types::MCPContent;
    use crate::models::chat::Message;

    fn assistant_message(id: &str, text: &str) -> Message {
        Message {
            id: id.to_string(),
            session_id: "sess".to_string(),
            role: "assistant".to_string(),
            content: vec![MCPContent::Text {
                text: text.to_string(),
            }],
            tool_calls: None,
            tool_call_id: None,
            is_streaming: None,
            thinking: None,
            thinking_signature: None,
            assistant_id: None,
            attachments: None,
            tool_use: None,
            usage: None,
            prompt_tokens: None,
            created_at: 1,
            updated_at: 1,
            source: None,
            error: None,
            metadata: None,
        }
    }

    let messages = vec![
        assistant_message("asst-1", "first"),
        Message {
            id: "tool-1".to_string(),
            session_id: "sess".to_string(),
            role: "tool".to_string(),
            content: vec![MCPContent::Text {
                text: "tool output".to_string(),
            }],
            tool_calls: None,
            tool_call_id: None,
            is_streaming: None,
            thinking: None,
            thinking_signature: None,
            assistant_id: None,
            attachments: None,
            tool_use: None,
            usage: None,
            prompt_tokens: None,
            created_at: 2,
            updated_at: 2,
            source: None,
            error: None,
            metadata: None,
        },
        assistant_message("asst-2", "final answer"),
    ];

    let latest = latest_assistant_message_from_cache(&messages).expect("assistant");
    assert_eq!(latest.id, "asst-2");
    let MCPContent::Text { text, .. } = &latest.content[0] else {
        panic!("expected text content");
    };
    assert_eq!(text, "final answer");
}
