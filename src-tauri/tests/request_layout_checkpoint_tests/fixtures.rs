//! Shared builders and doubles for the request-layout integration tests
//! (#3680), extracted verbatim from the former
//! `request_layout_checkpoint_tests.rs` root: message builders plus the
//! #3384 epoch-frozen section/block helpers.

use std::collections::BTreeMap;

use tauri_mcp_agent_lib::agent::llm::{
    SessionContextBlock, SessionContextEpochState, SessionContextSection, SessionContextSections,
};
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::models::chat::{Message, MessageSource};

pub(super) fn make_user_message(id: &str, source: Option<MessageSource>) -> Message {
    Message {
        id: id.to_string(),
        session_id: "session-1".to_string(),
        role: "user".to_string(),
        content: vec![MCPContent::Text {
            text: "hello".to_string(),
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
        source,
        error: None,
        metadata: None,
    }
}

pub(super) fn make_assistant_message(id: &str) -> Message {
    Message {
        id: id.to_string(),
        session_id: "session-1".to_string(),
        role: "assistant".to_string(),
        content: vec![MCPContent::Text {
            text: "ok".to_string(),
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

pub(super) fn make_tool_message(id: &str, tool_call_id: &str) -> Message {
    Message {
        id: id.to_string(),
        session_id: "session-1".to_string(),
        role: "tool".to_string(),
        content: vec![MCPContent::Text {
            text: "tool-result".to_string(),
        }],
        tool_calls: None,
        tool_call_id: Some(tool_call_id.to_string()),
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

pub(super) fn text_at(message: &Message, index: usize) -> &str {
    match &message.content[index] {
        MCPContent::Text { text, .. } => text.as_str(),
        other => panic!("expected text content, got {:?}", other),
    }
}

/// The four builtin sections used across the epoch tests, with flexible
/// presence so removals and single-section changes are expressible.
/// Placement mirrors production (`prompt/mod.rs` volatile split): the time
/// section is the context-provider block; planning, workspace, and browser
/// are service contexts.
pub(super) fn epoch_sections(
    planning: &str,
    hour: &str,
    workspace: Option<&str>,
    browser: Option<&str>,
    hook: Option<&str>,
) -> SessionContextSections {
    let mut services = vec![SessionContextSection {
        key: "planning".to_string(),
        text: planning.to_string(),
    }];
    if let Some(text) = workspace {
        services.push(SessionContextSection {
            key: "workspace".to_string(),
            text: text.to_string(),
        });
    }
    if let Some(text) = browser {
        services.push(SessionContextSection {
            key: "browser".to_string(),
            text: text.to_string(),
        });
    }
    SessionContextSections {
        hook_turn: hook.map(|text| SessionContextSection {
            key: "hook-turn".to_string(),
            text: text.to_string(),
        }),
        context_providers: Some(SessionContextSection {
            key: "hour".to_string(),
            text: hour.to_string(),
        }),
        services,
    }
}

/// A stored epoch state whose baseline matches
/// `epoch_sections("plan-v1", "10:00", Some("repo-a"), Some("browser-idle"), None)`.
pub(super) fn frozen_epoch(blocks: Vec<SessionContextBlock>) -> SessionContextEpochState {
    let mut sections = BTreeMap::new();
    sections.insert("planning".to_string(), "plan-v1".to_string());
    sections.insert("workspace".to_string(), "repo-a".to_string());
    sections.insert("browser".to_string(), "browser-idle".to_string());
    sections.insert("hour".to_string(), "10:00".to_string());
    SessionContextEpochState {
        compact_record_id: None,
        sections,
        blocks,
    }
}

pub(super) fn frozen_block(id: &str, anchor: &str) -> SessionContextBlock {
    SessionContextBlock {
        id: id.to_string(),
        anchor_message_id: anchor.to_string(),
        after_anchor: false,
        text: format!("<session-context>FROZEN-{id}</session-context>"),
    }
}

/// (id, text) of every frozen scaffolding message, in layout order.
pub(super) fn frozen_pairs(messages: &[Message]) -> Vec<(String, String)> {
    messages
        .iter()
        .filter(|message| message.is_request_layout_scaffolding_message())
        .map(|message| (message.id.clone(), text_at(message, 0).to_string()))
        .collect()
}
