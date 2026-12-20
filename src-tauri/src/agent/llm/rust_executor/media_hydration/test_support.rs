//! Shared message fixture builder for the `media_hydration` tests.

use crate::mcp::types::MCPContent;
use crate::models::chat::Message;

pub(super) fn make_message(id: &str, role: &str, content: Vec<MCPContent>) -> Message {
    Message {
        id: id.to_string(),
        session_id: "s1".to_string(),
        role: role.to_string(),
        content,
        tool_calls: None,
        tool_call_id: (role == "tool").then(|| format!("call-{id}")),
        is_streaming: None,
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage: None,
        prompt_tokens: None,
        created_at: 0,
        updated_at: 0,
        source: None,
        error: None,
        metadata: None,
    }
}
