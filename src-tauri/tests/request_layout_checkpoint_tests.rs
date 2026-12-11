//! Windows-safe coverage for LLM request layout / session-context injection.
//! (Standalone binary — does not pull AppHandle/WebView into the link.)
//!
//! Since #3384 the volatile session context is sent epoch-frozen: one full
//! `<session-context>` block per epoch, then only changed-section delta
//! blocks, all re-inserted byte-identically so the provider prompt cache
//! keeps hitting.

use std::collections::BTreeMap;
use tauri_mcp_agent_lib::agent::llm::token_utils;
use tauri_mcp_agent_lib::agent::llm::{
    build_request_layout, build_request_layout_with_epoch_state,
    frozen_session_context_block_message, is_custom_openai_compatible_provider,
    provider_uses_synthetic_session_context, select_last_submitted_input_message_id,
    synthetic_session_context_insert_index, SessionContextBlock, SessionContextEpochState,
    SessionContextLayoutInput, SessionContextSection, SessionContextSections,
};
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::models::chat::{Message, MessageSource};

fn make_user_message(id: &str, source: Option<MessageSource>) -> Message {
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

fn make_assistant_message(id: &str) -> Message {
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

fn make_tool_message(id: &str, tool_call_id: &str) -> Message {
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

fn text_at(message: &Message, index: usize) -> &str {
    match &message.content[index] {
        MCPContent::Text { text, .. } => text.as_str(),
        other => panic!("expected text content, got {:?}", other),
    }
}

#[test]
fn custom_openai_compatible_provider_uses_synthetic_session_context() {
    assert!(is_custom_openai_compatible_provider("custom:local-vllm"));
    assert!(!is_custom_openai_compatible_provider("custom:"));
    assert!(!is_custom_openai_compatible_provider("openai"));
    assert!(provider_uses_synthetic_session_context("custom:local-vllm"));

    let layout = build_request_layout(
        "custom:local-vllm",
        "session-1",
        Some("system".to_string()),
        Some("background context".to_string()),
        vec![make_user_message("real-user", Some(MessageSource::Ui))],
    );

    assert_eq!(layout.messages.len(), 2);
    assert!(layout.messages[0].is_request_layout_scaffolding_message());
    assert!(layout.messages[0]
        .id
        .starts_with("custom-openai-session-context-"));
    assert_eq!(layout.messages[1].id, "real-user");
    assert!(text_at(&layout.messages[0], 0).contains("not a user request"));
}

#[test]
fn synthetic_session_context_is_placed_before_latest_external_user_on_first_turn() {
    let layout = build_request_layout(
        "openai",
        "session-1",
        Some("system".to_string()),
        Some("background context".to_string()),
        vec![make_user_message("real-user", Some(MessageSource::Ui))],
    );

    assert_eq!(
        select_last_submitted_input_message_id(&layout.messages).as_deref(),
        Some("real-user")
    );
    assert!(layout.messages[0].is_request_layout_scaffolding_message());
    assert_eq!(
        layout.messages.last().map(|m| m.id.as_str()),
        Some("real-user")
    );
    assert!(text_at(&layout.messages[0], 0).contains("<session-context>"));
}

#[test]
fn synthetic_session_context_is_placed_before_previous_assistant() {
    let messages = vec![
        make_user_message("user-1", Some(MessageSource::Ui)),
        make_assistant_message("assistant-1"),
        make_user_message("user-2", Some(MessageSource::Ui)),
    ];
    assert_eq!(synthetic_session_context_insert_index(&messages), 1);

    let layout = build_request_layout(
        "openai",
        "session-1",
        Some("system".to_string()),
        Some("background context".to_string()),
        messages,
    );

    assert_eq!(layout.messages.len(), 4);
    assert!(layout.messages[1].is_request_layout_scaffolding_message());
    assert_eq!(layout.messages[2].id, "assistant-1");
    assert_eq!(layout.messages[3].id, "user-2");
    assert_eq!(
        layout.messages.last().map(|m| m.role.as_str()),
        Some("user")
    );
    assert!(!layout
        .messages
        .last()
        .unwrap()
        .is_request_layout_scaffolding_message());
}

#[test]
fn synthetic_session_context_is_placed_before_assistant_in_tool_loop() {
    let messages = vec![
        make_user_message("user-1", Some(MessageSource::Ui)),
        make_assistant_message("assistant-1"),
        make_tool_message("tool-1", "call-1"),
        make_tool_message("tool-2", "call-2"),
    ];
    assert_eq!(synthetic_session_context_insert_index(&messages), 1);

    let layout = build_request_layout(
        "openai",
        "session-1",
        Some("system".to_string()),
        Some("background context".to_string()),
        messages,
    );

    assert!(layout.messages[1].is_request_layout_scaffolding_message());
    assert_eq!(layout.messages[2].id, "assistant-1");
    assert_eq!(
        layout.messages.last().map(|m| m.role.as_str()),
        Some("tool")
    );
}

#[test]
fn synthetic_session_context_stays_before_compaction_overlay() {
    let layout = build_request_layout(
        "openai",
        "session-1",
        Some("system".to_string()),
        Some("background context".to_string()),
        vec![
            make_user_message("real-user", Some(MessageSource::Ui)),
            make_user_message(
                "compaction-instruction-1",
                Some(MessageSource::CompactionInstruction),
            ),
        ],
    );

    // First turn + overlay: SC before external user; overlay remains last.
    assert_eq!(layout.messages.len(), 3);
    assert!(layout.messages[0].is_request_layout_scaffolding_message());
    assert_eq!(layout.messages[1].id, "real-user");
    assert!(layout.messages[2].is_compaction_overlay_message());
    assert_eq!(
        select_last_submitted_input_message_id(&layout.messages).as_deref(),
        Some("real-user")
    );
}

#[test]
fn synthetic_session_context_before_assistant_keeps_compaction_overlay_last() {
    let messages = vec![
        make_user_message("user-1", Some(MessageSource::Ui)),
        make_assistant_message("assistant-1"),
        make_user_message("user-2", Some(MessageSource::Ui)),
        make_user_message(
            "compaction-instruction-1",
            Some(MessageSource::CompactionInstruction),
        ),
    ];
    assert_eq!(synthetic_session_context_insert_index(&messages), 1);

    let layout = build_request_layout(
        "openai",
        "session-1",
        Some("system".to_string()),
        Some("sc".to_string()),
        messages,
    );

    assert!(layout.messages[1].is_request_layout_scaffolding_message());
    assert_eq!(layout.messages[2].id, "assistant-1");
    assert!(layout
        .messages
        .last()
        .unwrap()
        .is_compaction_overlay_message());
}

#[test]
fn anthropic_includes_disclaimer_without_xml_wrapper() {
    let layout = build_request_layout(
        "anthropic",
        "session-1",
        Some("system".to_string()),
        Some("background context".to_string()),
        vec![make_user_message("real-user", Some(MessageSource::Ui))],
    );

    let text = text_at(&layout.messages[0], 0);
    assert!(!text.contains("<session-context>"));
    assert!(text.contains("not a user request"));
    assert!(text.contains("background context"));
}

#[test]
fn non_synthetic_provider_merges_context_into_last_user_message() {
    let layout = build_request_layout(
        "together",
        "session-1",
        Some("system prompt".to_string()),
        Some("volatile context".to_string()),
        vec![make_user_message("real-user", Some(MessageSource::Ui))],
    );

    // System prompt should remain unchanged
    assert_eq!(layout.system_prompt.as_deref(), Some("system prompt"));

    // The user message's content should now contain the volatile context
    assert_eq!(layout.messages.len(), 1);
    let content = &layout.messages[0].content;
    assert!(content.len() > 1); // contains merged context + original text
    let text = text_at(&layout.messages[0], 0);
    assert!(text.contains("<session-context>"));
    assert!(text.contains("not a user request"));
    assert!(text.contains("volatile context"));
}

#[test]
fn non_synthetic_provider_falls_back_to_system_prompt_when_no_user_message() {
    let layout = build_request_layout(
        "together",
        "session-1",
        Some("system prompt".to_string()),
        Some("volatile context".to_string()),
        vec![],
    );

    let system = layout.system_prompt.expect("system prompt");
    assert!(system.starts_with("system prompt\n\n"));
    assert!(system.contains("<session-context>"));
    assert!(system.contains("not a user request"));
    assert!(system.contains("volatile context"));
    assert_eq!(layout.messages.len(), 0);
}

// ---------------------------------------------------------------------------
// #3384 epoch-frozen session-context deltas (acceptance 1-8, 10)
// ---------------------------------------------------------------------------

/// The four builtin sections used across the epoch tests, with flexible
/// presence so removals and single-section changes are expressible.
fn epoch_sections(
    planning: &str,
    hour: &str,
    workspace: Option<&str>,
    browser: Option<&str>,
    hook: Option<&str>,
) -> SessionContextSections {
    let mut services = Vec::new();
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
    services.push(SessionContextSection {
        key: "hour".to_string(),
        text: hour.to_string(),
    });
    SessionContextSections {
        hook_turn: hook.map(|text| SessionContextSection {
            key: "hook-turn".to_string(),
            text: text.to_string(),
        }),
        context_providers: Some(SessionContextSection {
            key: "planning".to_string(),
            text: planning.to_string(),
        }),
        services,
    }
}

/// A stored epoch state whose baseline matches
/// `epoch_sections("plan-v1", "10:00", Some("repo-a"), Some("browser-idle"), None)`.
fn frozen_epoch(blocks: Vec<SessionContextBlock>) -> SessionContextEpochState {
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

fn frozen_block(id: &str, anchor: &str) -> SessionContextBlock {
    SessionContextBlock {
        id: id.to_string(),
        anchor_message_id: anchor.to_string(),
        text: format!("<session-context>FROZEN-{id}</session-context>"),
    }
}

/// (id, text) of every frozen scaffolding message, in layout order.
fn frozen_pairs(messages: &[Message]) -> Vec<(String, String)> {
    messages
        .iter()
        .filter(|message| message.is_request_layout_scaffolding_message())
        .map(|message| (message.id.clone(), text_at(message, 0).to_string()))
        .collect()
}

/// #3384 acceptance 1 + 2: the first request of an epoch sends one full
/// block before the latest external user; an unchanged follow-up adds no
/// block and keeps the frozen prefix byte-identical.
#[test]
fn first_request_starts_an_epoch_with_one_full_block_then_freezes_unchanged_sections() {
    let (layout1, outcome1) = build_request_layout_with_epoch_state(
        "openai",
        "session-1",
        Some("system".to_string()),
        SessionContextLayoutInput {
            sections: epoch_sections(
                "plan-v1",
                "10:00",
                Some("repo-a"),
                Some("browser-idle"),
                None,
            ),
            compact_record_id: None,
            epoch: None,
        },
        vec![make_user_message("real-user", Some(MessageSource::Ui))],
    );

    // Acceptance 1: one full block right before the latest external user.
    assert!(outcome1.new_epoch);
    assert_eq!(outcome1.block_count, 1);
    assert_eq!(layout1.messages.len(), 2);
    assert!(layout1.messages[0].is_request_layout_scaffolding_message());
    assert_eq!(layout1.messages[0].id, "openai-session-context-real-user-0");
    assert_eq!(layout1.messages[1].id, "real-user");
    let block_text = text_at(&layout1.messages[0], 0);
    for expected in ["plan-v1", "repo-a", "browser-idle", "10:00"] {
        assert!(
            block_text.contains(expected),
            "the full block must contain {expected}"
        );
    }
    assert!(block_text.contains("<session-context>"));
    // The stored baseline advanced to this request's builtin sections.
    assert_eq!(
        outcome1
            .next_state
            .sections
            .get("planning")
            .map(String::as_str),
        Some("plan-v1")
    );
    assert_eq!(outcome1.next_state.blocks.len(), 1);

    // Acceptance 2: unchanged sections next turn → no new block, and the
    // frozen prefix stays byte-identical.
    let (layout2, outcome2) = build_request_layout_with_epoch_state(
        "openai",
        "session-1",
        Some("system".to_string()),
        SessionContextLayoutInput {
            sections: epoch_sections(
                "plan-v1",
                "10:00",
                Some("repo-a"),
                Some("browser-idle"),
                None,
            ),
            compact_record_id: None,
            epoch: Some(outcome1.next_state.clone()),
        },
        vec![
            make_user_message("real-user", Some(MessageSource::Ui)),
            make_assistant_message("assistant-1"),
        ],
    );

    assert!(!outcome2.new_epoch);
    assert_eq!(outcome2.block_count, 1);
    assert_eq!(outcome2.sc_tokens_added, 0);
    assert_eq!(
        frozen_pairs(&layout2.messages),
        frozen_pairs(&layout1.messages)
    );
    assert_eq!(layout2.messages.len(), 3);
    assert!(layout2.messages[0].is_request_layout_scaffolding_message());
    assert_eq!(layout2.messages[1].id, "real-user");
    assert_eq!(layout2.messages[2].id, "assistant-1");
}

/// #3384 acceptance 3: a changed section adds exactly one delta block before
/// the latest assistant message, carrying only the changed section; the old
/// frozen block is re-inserted unchanged.
#[test]
fn changed_planning_section_adds_one_delta_block_before_the_latest_assistant() {
    let epoch = frozen_epoch(vec![frozen_block("frozen-0", "real-user")]);
    let (layout, outcome) = build_request_layout_with_epoch_state(
        "openai",
        "session-1",
        Some("system".to_string()),
        SessionContextLayoutInput {
            sections: epoch_sections(
                "plan-v2",
                "10:00",
                Some("repo-a"),
                Some("browser-idle"),
                None,
            ),
            compact_record_id: None,
            epoch: Some(epoch),
        },
        vec![
            make_user_message("real-user", Some(MessageSource::Ui)),
            make_assistant_message("assistant-1"),
            make_user_message("real-user-2", Some(MessageSource::Ui)),
        ],
    );

    assert!(!outcome.new_epoch);
    assert_eq!(outcome.block_count, 2);
    // [frozen(real-user), real-user, delta(assistant-1), assistant-1, real-user-2]
    assert_eq!(layout.messages.len(), 5);
    assert_eq!(layout.messages[0].id, "frozen-0");
    assert_eq!(
        text_at(&layout.messages[0], 0),
        "<session-context>FROZEN-frozen-0</session-context>",
        "the frozen block is re-inserted byte-identically"
    );
    assert_eq!(layout.messages[1].id, "real-user");
    assert_eq!(
        layout.messages[2].id,
        "openai-session-context-assistant-1-0"
    );
    let delta_text = text_at(&layout.messages[2], 0);
    assert!(delta_text.contains("plan-v2"));
    assert!(!delta_text.contains("plan-v1"));
    // Only the changed section is re-sent; unchanged ones stay cached.
    assert!(!delta_text.contains("repo-a"));
    assert!(!delta_text.contains("browser-idle"));
    assert!(!delta_text.contains("10:00"));
    assert!(!delta_text.contains("Available Tools"));
    assert_eq!(layout.messages[3].id, "assistant-1");
    assert_eq!(layout.messages[4].id, "real-user-2");
    // The baseline advanced to the new planning text; the old block survived.
    assert_eq!(
        outcome
            .next_state
            .sections
            .get("planning")
            .map(String::as_str),
        Some("plan-v2")
    );
    assert_eq!(outcome.next_state.blocks.len(), 2);
    assert_eq!(
        outcome.next_state.blocks[0],
        frozen_block("frozen-0", "real-user")
    );
}

/// #3384 acceptance 4: a removed section appears as a `- <key>: none` line
/// in the delta block.
#[test]
fn removed_section_appears_as_a_none_line_in_the_delta_block() {
    let epoch = frozen_epoch(vec![frozen_block("frozen-0", "real-user")]);
    let (layout, outcome) = build_request_layout_with_epoch_state(
        "openai",
        "session-1",
        Some("system".to_string()),
        SessionContextLayoutInput {
            // workspace + browser removed, planning + hour unchanged.
            sections: epoch_sections("plan-v1", "10:00", None, None, None),
            compact_record_id: None,
            epoch: Some(epoch),
        },
        vec![
            make_user_message("real-user", Some(MessageSource::Ui)),
            make_assistant_message("assistant-1"),
        ],
    );

    assert!(!outcome.new_epoch);
    assert_eq!(outcome.block_count, 2);
    let delta_text = text_at(&layout.messages[2], 0);
    assert!(delta_text.contains("- browser: none"));
    assert!(delta_text.contains("- workspace: none"));
    assert!(!delta_text.contains("browser-idle"));
    assert!(!delta_text.contains("repo-a"));
    // Unchanged sections are not re-sent.
    assert!(!delta_text.contains("plan-v1"));
    assert!(!delta_text.contains("10:00"));
    // The baseline dropped the removed keys and kept the rest.
    assert!(!outcome.next_state.sections.contains_key("workspace"));
    assert!(!outcome.next_state.sections.contains_key("browser"));
    assert_eq!(
        outcome
            .next_state
            .sections
            .get("planning")
            .map(String::as_str),
        Some("plan-v1")
    );
}

/// #3384 acceptance 5: a hook turn context alone adds a delta block that
/// carries only the hook text and never enters the diff baseline.
#[test]
fn hook_turn_context_adds_a_delta_block_without_builtin_changes() {
    let epoch = frozen_epoch(vec![frozen_block("frozen-0", "real-user")]);
    let (layout, outcome) = build_request_layout_with_epoch_state(
        "openai",
        "session-1",
        Some("system".to_string()),
        SessionContextLayoutInput {
            sections: epoch_sections(
                "plan-v1",
                "10:00",
                Some("repo-a"),
                Some("browser-idle"),
                Some("hook-event-text"),
            ),
            compact_record_id: None,
            epoch: Some(epoch),
        },
        vec![
            make_user_message("real-user", Some(MessageSource::Ui)),
            make_assistant_message("assistant-1"),
        ],
    );

    assert!(!outcome.new_epoch);
    assert_eq!(outcome.block_count, 2);
    let delta_text = text_at(&layout.messages[2], 0);
    assert!(delta_text.contains("hook-event-text"));
    assert!(delta_text.contains("Plugin Hook Turn Context"));
    // Builtins are unchanged → nothing else is re-sent.
    assert!(!delta_text.contains("plan-v1"));
    assert!(!delta_text.contains("repo-a"));
    assert!(!delta_text.contains("browser-idle"));
    assert!(!delta_text.contains("10:00"));
    // The hook section is event data: never part of the baseline.
    assert!(!outcome.next_state.sections.contains_key("hook-turn"));
    assert_eq!(
        outcome
            .next_state
            .sections
            .get("planning")
            .map(String::as_str),
        Some("plan-v1")
    );
}

/// #3384 acceptance 6: an hour change re-sends only the changed service
/// section, under the services header.
#[test]
fn hour_change_resends_only_the_changed_service_section() {
    let epoch = frozen_epoch(vec![frozen_block("frozen-0", "real-user")]);
    let (layout, outcome) = build_request_layout_with_epoch_state(
        "openai",
        "session-1",
        Some("system".to_string()),
        SessionContextLayoutInput {
            sections: epoch_sections(
                "plan-v1",
                "11:00",
                Some("repo-a"),
                Some("browser-idle"),
                None,
            ),
            compact_record_id: None,
            epoch: Some(epoch),
        },
        vec![
            make_user_message("real-user", Some(MessageSource::Ui)),
            make_assistant_message("assistant-1"),
        ],
    );

    assert!(!outcome.new_epoch);
    assert_eq!(outcome.block_count, 2);
    let delta_text = text_at(&layout.messages[2], 0);
    assert!(delta_text.contains("11:00"));
    assert!(delta_text.contains("Available Tools"));
    assert!(!delta_text.contains("10:00"));
    assert!(!delta_text.contains("plan-v1"));
    assert!(!delta_text.contains("repo-a"));
    assert!(!delta_text.contains("browser-idle"));
    assert_eq!(
        outcome.next_state.sections.get("hour").map(String::as_str),
        Some("11:00")
    );
}

/// #3384 acceptance 7: a changed compact record id starts a new epoch — one
/// full block, all old blocks cleared.
#[test]
fn changed_compact_record_id_starts_a_new_epoch_and_clears_old_blocks() {
    let epoch = frozen_epoch(vec![
        frozen_block("frozen-0", "real-user"),
        frozen_block("frozen-1", "assistant-1"),
    ]);
    let (layout, outcome) = build_request_layout_with_epoch_state(
        "openai",
        "session-1",
        Some("system".to_string()),
        SessionContextLayoutInput {
            sections: epoch_sections(
                "plan-v2",
                "10:00",
                Some("repo-a"),
                Some("browser-idle"),
                None,
            ),
            compact_record_id: Some("rec-2".to_string()),
            epoch: Some(epoch),
        },
        vec![
            make_user_message("real-user", Some(MessageSource::Ui)),
            make_assistant_message("assistant-1"),
            make_user_message("real-user-2", Some(MessageSource::Ui)),
        ],
    );

    assert!(outcome.new_epoch);
    assert_eq!(outcome.block_count, 1);
    assert_eq!(frozen_pairs(&layout.messages).len(), 1);
    // One full block before the latest assistant, carrying the full SC.
    assert_eq!(layout.messages[0].id, "real-user");
    assert_eq!(
        layout.messages[1].id,
        "openai-session-context-assistant-1-0"
    );
    let block_text = text_at(&layout.messages[1], 0);
    for expected in ["plan-v2", "repo-a", "browser-idle", "10:00"] {
        assert!(block_text.contains(expected));
    }
    assert!(!block_text.contains("plan-v1"));
    // Both old blocks are gone; the new state records the compact id.
    assert_eq!(outcome.next_state.blocks.len(), 1);
    assert_eq!(
        outcome.next_state.compact_record_id.as_deref(),
        Some("rec-2")
    );
    assert_eq!(
        outcome.next_state.blocks[0].anchor_message_id,
        "assistant-1"
    );
}

/// #3384 acceptance 8: a frozen block whose anchor message is missing from
/// the current list starts a new epoch.
#[test]
fn missing_block_anchor_starts_a_new_epoch() {
    let epoch = frozen_epoch(vec![frozen_block("frozen-0", "gone-msg")]);
    let (layout, outcome) = build_request_layout_with_epoch_state(
        "openai",
        "session-1",
        Some("system".to_string()),
        SessionContextLayoutInput {
            sections: epoch_sections(
                "plan-v1",
                "10:00",
                Some("repo-a"),
                Some("browser-idle"),
                None,
            ),
            compact_record_id: None,
            epoch: Some(epoch),
        },
        vec![
            make_user_message("real-user", Some(MessageSource::Ui)),
            make_assistant_message("assistant-1"),
        ],
    );

    assert!(outcome.new_epoch);
    assert_eq!(outcome.block_count, 1);
    assert_eq!(frozen_pairs(&layout.messages).len(), 1);
    assert_eq!(layout.messages[0].id, "real-user");
    assert_eq!(
        layout.messages[1].id,
        "openai-session-context-assistant-1-0"
    );
    let block_text = text_at(&layout.messages[1], 0);
    assert!(block_text.contains("plan-v1"));
    assert!(!block_text.contains("FROZEN-frozen-0"));
    assert_eq!(outcome.next_state.blocks.len(), 1);
    assert_eq!(
        outcome.next_state.blocks[0].anchor_message_id,
        "assistant-1"
    );
}

/// #3384 acceptance 10: a non-synthetic provider merges the full current
/// session context into the last user message on every request (no lag) and
/// never stores blocks.
#[test]
fn non_synthetic_provider_merges_full_current_context_and_stores_no_blocks() {
    let epoch = frozen_epoch(vec![frozen_block("frozen-0", "real-user")]);
    let (layout, outcome) = build_request_layout_with_epoch_state(
        "together",
        "session-1",
        Some("system prompt".to_string()),
        SessionContextLayoutInput {
            sections: epoch_sections(
                "plan-v2",
                "11:00",
                Some("repo-a"),
                Some("browser-idle"),
                Some("hook-now"),
            ),
            compact_record_id: None,
            epoch: Some(epoch.clone()),
        },
        vec![make_user_message("real-user", Some(MessageSource::Ui))],
    );

    assert_eq!(outcome.block_count, 0);
    assert_eq!(outcome.sc_tokens_total, 0);
    assert_eq!(outcome.sc_tokens_added, 0);
    assert!(!outcome.new_epoch);
    assert_eq!(
        outcome.next_state, epoch,
        "the non-synthetic path must not store or advance blocks"
    );
    assert_eq!(layout.messages.len(), 1);
    assert!(!layout.messages[0].is_request_layout_scaffolding_message());
    assert_eq!(layout.system_prompt.as_deref(), Some("system prompt"));
    let merged = text_at(&layout.messages[0], 0);
    for expected in ["plan-v2", "repo-a", "browser-idle", "11:00", "hook-now"] {
        assert!(
            merged.contains(expected),
            "the full current SC (no lag) must contain {expected}"
        );
    }
    assert!(merged.contains("<session-context>"));

    // Next request with different sections merges the new current context —
    // still no lag from any stored state.
    let (layout2, outcome2) = build_request_layout_with_epoch_state(
        "together",
        "session-1",
        Some("system prompt".to_string()),
        SessionContextLayoutInput {
            sections: epoch_sections(
                "plan-v3",
                "11:00",
                Some("repo-a"),
                Some("browser-idle"),
                None,
            ),
            compact_record_id: None,
            epoch: Some(outcome.next_state.clone()),
        },
        vec![make_user_message("real-user", Some(MessageSource::Ui))],
    );
    assert_eq!(outcome2.block_count, 0);
    let merged2 = text_at(&layout2.messages[0], 0);
    assert!(merged2.contains("plan-v3"));
    assert!(!merged2.contains("plan-v2"));
}

// ---------------------------------------------------------------------------
// #3384 part A: offline perf comparison on a scripted session (13 requests).
// Run with `-- --nocapture` to see the table; paste it into the PR body.
// ---------------------------------------------------------------------------

fn long_text(prefix: &str, times: usize) -> String {
    format!(
        "{}{}",
        prefix,
        " the quick brown fox jumps over the lazy dog".repeat(times)
    )
}

fn make_assistant_reply(id: &str, text: &str) -> Message {
    let mut message = make_assistant_message(id);
    message.content = vec![MCPContent::Text {
        text: text.to_string(),
    }];
    message
}

fn make_perf_overlay_message() -> Message {
    let mut message = make_user_message(
        "compaction-instruction-perf",
        Some(MessageSource::CompactionInstruction),
    );
    message.content = vec![MCPContent::Text {
        text: long_text("compaction instruction", 6),
    }];
    message
}

/// One scripted request: the volatile sections for this turn, the messages
/// that join the history right before it (the previous provider response and
/// tool results — also the cached-baseline additions for the resend metric),
/// and the two optional compaction markers.
struct PerfStep {
    label: &'static str,
    planning: String,
    hour: String,
    workspace: Option<String>,
    browser: Option<String>,
    hook: Option<String>,
    compact_record_id: Option<String>,
    appended: Vec<Message>,
    append_overlay: bool,
    compaction_checkpoint: bool,
}

impl PerfStep {
    fn sections(&self) -> SessionContextSections {
        epoch_sections(
            &self.planning,
            &self.hour,
            self.workspace.as_deref(),
            self.browser.as_deref(),
            self.hook.as_deref(),
        )
    }
}

fn perf_step(
    label: &'static str,
    planning: String,
    hour: &str,
    workspace: Option<&str>,
    browser: Option<&str>,
    hook: Option<String>,
    compact_record_id: Option<&str>,
    appended: Vec<Message>,
) -> PerfStep {
    PerfStep {
        label,
        planning,
        hour: hour.to_string(),
        workspace: workspace.map(str::to_string),
        browser: browser.map(str::to_string),
        hook,
        compact_record_id: compact_record_id.map(str::to_string),
        appended,
        append_overlay: false,
        compaction_checkpoint: false,
    }
}

/// 13 requests covering every state change the issue asks for: planning
/// updates, a workspace update, a removed browser section, one hook turn, an
/// hour change, and one compaction (new compact record id + trailing overlay).
fn perf_script() -> Vec<PerfStep> {
    let reply = |id: &str| make_assistant_reply(id, &long_text("assistant reply", 2));
    let mut steps = vec![
        perf_step(
            "epoch start (full SC)",
            long_text("planning-v1", 6),
            "10:00",
            Some("repo-a"),
            Some(&long_text("browser-idle", 3)),
            None,
            None,
            vec![],
        ),
        perf_step(
            "no change",
            long_text("planning-v1", 6),
            "10:00",
            Some("repo-a"),
            Some(&long_text("browser-idle", 3)),
            None,
            None,
            vec![reply("a1")],
        ),
        perf_step(
            "planning update",
            long_text("planning-v2", 6),
            "10:00",
            Some("repo-a"),
            Some(&long_text("browser-idle", 3)),
            None,
            None,
            vec![reply("a2"), make_tool_message("t2", "call-2")],
        ),
        perf_step(
            "workspace update",
            long_text("planning-v2", 6),
            "10:00",
            Some("repo-b"),
            Some(&long_text("browser-idle", 3)),
            None,
            None,
            vec![reply("a3")],
        ),
        perf_step(
            "browser section removed",
            long_text("planning-v2", 6),
            "10:00",
            Some("repo-b"),
            None,
            None,
            None,
            vec![reply("a4"), make_tool_message("t4", "call-4")],
        ),
        perf_step(
            "hook turn",
            long_text("planning-v2", 6),
            "10:00",
            Some("repo-b"),
            None,
            Some(long_text("hook-event", 4)),
            None,
            vec![reply("a5")],
        ),
        perf_step(
            "hour change",
            long_text("planning-v2", 6),
            "11:00",
            Some("repo-b"),
            None,
            None,
            None,
            vec![reply("a6"), make_tool_message("t6", "call-6")],
        ),
        perf_step(
            "no change",
            long_text("planning-v2", 6),
            "11:00",
            Some("repo-b"),
            None,
            None,
            None,
            vec![reply("a7")],
        ),
        perf_step(
            "planning update",
            long_text("planning-v3", 6),
            "11:00",
            Some("repo-b"),
            None,
            None,
            None,
            vec![reply("a8"), make_tool_message("t8", "call-8")],
        ),
        perf_step(
            "compaction (new compact record id)",
            long_text("planning-v3", 6),
            "11:00",
            Some("repo-b"),
            None,
            None,
            Some("rec-2"),
            vec![reply("a9")],
        ),
        perf_step(
            "no change after compaction",
            long_text("planning-v3", 6),
            "11:00",
            Some("repo-b"),
            None,
            None,
            Some("rec-2"),
            vec![reply("a10"), make_tool_message("t10", "call-10")],
        ),
        perf_step(
            "workspace update after compaction",
            long_text("planning-v3", 6),
            "11:00",
            Some("repo-c"),
            None,
            None,
            Some("rec-2"),
            vec![reply("a11")],
        ),
        perf_step(
            "new user turn, no change",
            long_text("planning-v3", 6),
            "11:00",
            Some("repo-c"),
            None,
            None,
            Some("rec-2"),
            vec![
                reply("a12"),
                make_user_message("u2", Some(MessageSource::Ui)),
            ],
        ),
    ];
    // The compaction request simulation runs against the cache right after
    // request 9 (the last normal request before the compaction at request 10).
    steps[8].compaction_checkpoint = true;
    steps[9].append_overlay = true;
    steps
}

/// Replica of the pre-#3384 inject decision (old `request_layout.rs` at
/// origin/dev/0.9.x: `should_force_fresh_session_context` +
/// `resolve_session_context_inject`), so the table compares the old
/// lag/heartbeat send against the new epoch send on identical histories.
/// The old trim/empty guards are irrelevant here (script sections are never
/// empty), so they are left out.
fn old_inject_text(
    history: &[Message],
    current: &str,
    previous: Option<&str>,
    turns: u32,
    hook: bool,
) -> (String, bool) {
    const HEARTBEAT_TURNS: u32 = 8;
    let force_fresh = hook
        || previous.is_none()
        || !history.iter().any(|message| message.role == "assistant")
        || history
            .last()
            .is_some_and(|message| message.is_compaction_overlay_message())
        || turns >= HEARTBEAT_TURNS;
    let text = if force_fresh {
        current.to_string()
    } else {
        previous.unwrap_or(current).to_string()
    };
    (text, force_fresh)
}

fn message_key(message: &Message) -> (String, String, String) {
    let text = message
        .content
        .iter()
        .filter_map(|content| match content {
            MCPContent::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    (message.id.clone(), message.role.clone(), text)
}

/// First index where `next` diverges from the provider-cached `baseline`.
fn first_diff_index(next: &[Message], baseline: &[Message]) -> Option<usize> {
    for index in 0..next.len() {
        match baseline.get(index) {
            None => return Some(index),
            Some(previous) if message_key(&next[index]) != message_key(previous) => {
                return Some(index)
            }
            Some(_) => {}
        }
    }
    None
}

/// Tokens the provider re-processes for `layout` against its cached prefix:
/// everything from the first differing message onward.
fn resent_tokens(layout: &[Message], baseline: &[Message]) -> usize {
    match first_diff_index(layout, baseline) {
        Some(index) => layout[index..]
            .iter()
            .map(token_utils::estimate_tokens_bpe)
            .sum(),
        None => 0,
    }
}

/// #3384 part A: on a scripted 13-request session, the epoch-frozen delta
/// send re-processes at most the new delta block plus the genuinely new
/// messages, while the old lag/heartbeat arm re-sends the full session
/// context from the insertion point on every request. The compaction request
/// simulation shows the frozen-block restore (preparation.rs item 4) keeping
/// the payload on the cached prefix.
#[test]
fn epoch_frozen_deltas_reduce_resent_tokens_vs_the_old_lagged_arm() {
    const PROVIDER: &str = "openai";
    const SESSION: &str = "perf-session";
    let system = Some("stable system prompt".to_string());

    let mut history: Vec<Message> = vec![make_user_message("u1", Some(MessageSource::Ui))];
    let mut epoch_state: Option<SessionContextEpochState> = None;
    let mut previous_layout: Vec<Message> = Vec::new();
    let mut old_previous: Option<String> = None;
    let mut old_turns: u32 = 0;
    let mut old_hook = false;

    // (request, label, old resent, new resent, new block tokens, new SC total)
    let mut rows: Vec<(usize, &'static str, usize, usize, usize, usize)> = Vec::new();
    let mut compaction_report: Option<(usize, usize)> = None;

    for (index, step) in perf_script().into_iter().enumerate() {
        // The previous request's provider response and tool results join the
        // history and the provider-cached baseline right before this request.
        let mut added_tokens: usize = step
            .appended
            .iter()
            .map(token_utils::estimate_tokens_bpe)
            .sum();
        history.extend(step.appended.iter().cloned());
        let overlay = if step.append_overlay {
            Some(make_perf_overlay_message())
        } else {
            None
        };
        if let Some(overlay) = &overlay {
            added_tokens += token_utils::estimate_tokens_bpe(overlay);
            history.push(overlay.clone());
        }
        let mut baseline = previous_layout.clone();
        baseline.extend(step.appended.iter().cloned());
        if let Some(overlay) = &overlay {
            baseline.push(overlay.clone());
        }

        // Old arm: lagged/heartbeat full session context, one SC message.
        let current_text = step
            .sections()
            .render_or_none()
            .expect("script sections are never empty");
        let (old_text, old_force_fresh) = old_inject_text(
            &history,
            &current_text,
            old_previous.as_deref(),
            old_turns,
            old_hook,
        );
        let layout_old = build_request_layout(
            PROVIDER,
            SESSION,
            system.clone(),
            Some(old_text),
            history.clone(),
        );

        // New arm: epoch-frozen blocks + changed-section deltas.
        let (layout_new, outcome) = build_request_layout_with_epoch_state(
            PROVIDER,
            SESSION,
            system.clone(),
            SessionContextLayoutInput {
                sections: step.sections(),
                compact_record_id: step.compact_record_id.clone(),
                epoch: epoch_state.take(),
            },
            history.clone(),
        );
        epoch_state = Some(outcome.next_state.clone());

        // Advance both arms' state.
        old_previous = Some(current_text);
        old_turns = if old_force_fresh {
            0
        } else {
            old_turns.saturating_add(1)
        };
        old_hook = step.hook.is_some();
        previous_layout = layout_new.messages.clone();

        let old_resent = resent_tokens(&layout_old.messages, &baseline);
        let new_resent = resent_tokens(&layout_new.messages, &baseline);
        rows.push((
            index + 1,
            step.label,
            old_resent,
            new_resent,
            outcome.sc_tokens_added,
            outcome.sc_tokens_total,
        ));

        // Pass rule: outside an epoch start, the new arm re-processes at most
        // the new delta block plus the genuinely new messages.
        if !outcome.new_epoch {
            assert!(
                new_resent <= outcome.sc_tokens_added + added_tokens,
                "request {} ({}): new-arm resend {} exceeds delta block {} + new messages {}",
                index + 1,
                step.label,
                new_resent,
                outcome.sc_tokens_added,
                added_tokens
            );
        }

        // Compaction request simulation against the current cache. The real
        // payload builder trims/FIFO-fits, which is out of scope here; the
        // mechanism under test is the frozen-block restore (preparation.rs
        // item 4): a head window of the history plus the compaction overlay,
        // with and without the frozen blocks whose anchors are inside it.
        if step.compaction_checkpoint {
            let state_before_compaction = outcome.next_state.clone();
            let window: Vec<Message> = history.iter().take(8).cloned().collect();
            let compaction_overlay = make_perf_overlay_message();
            let overlay_only_tokens = token_utils::estimate_tokens_bpe(&compaction_overlay);

            let mut without: Vec<Message> = window.clone();
            without.push(compaction_overlay.clone());

            let mut with: Vec<Message> = Vec::new();
            for message in &window {
                for block in &state_before_compaction.blocks {
                    if block.anchor_message_id == message.id {
                        with.push(frozen_session_context_block_message(SESSION, block));
                    }
                }
                with.push(message.clone());
            }
            with.push(compaction_overlay);

            let resent_without = resent_tokens(&without, &layout_new.messages);
            let resent_with = resent_tokens(&with, &layout_new.messages);
            compaction_report = Some((resent_without, resent_with));
            assert!(
                resent_with < resent_without,
                "the frozen-block restore must keep the compaction payload on the cached prefix"
            );
            assert_eq!(
                resent_with, overlay_only_tokens,
                "with the restore, only the compaction overlay is re-processed"
            );
        }
    }

    println!("#3384 part A - offline perf comparison (estimate_tokens_bpe, provider=openai, 13 scripted requests)");
    println!(
        "{:<4} {:<40} {:>11} {:>11} {:>10} {:>13}",
        "req", "state change", "old resent", "new resent", "new block", "new SC total"
    );
    for (request, label, old_resent, new_resent, block_tokens, sc_total) in &rows {
        println!(
            "{:<4} {:<40} {:>11} {:>11} {:>10} {:>13}",
            request, label, old_resent, new_resent, block_tokens, sc_total
        );
    }
    if let Some((resent_without, resent_with)) = compaction_report {
        println!(
            "compaction request vs last normal request: without frozen-block restore = {resent_without} tokens re-sent, with restore = {resent_with} tokens (overlay only)"
        );
    }

    let old_total: usize = rows.iter().map(|row| row.2).sum();
    let new_total: usize = rows.iter().map(|row| row.3).sum();
    assert!(
        new_total * 2 < old_total,
        "the epoch arm must resend far less in total: new={new_total}, old={old_total}"
    );
}
