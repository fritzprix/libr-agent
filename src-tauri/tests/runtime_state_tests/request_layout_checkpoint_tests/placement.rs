//! Session-context placement tests (#3680): where the synthetic
//! `<session-context>` block lands per provider rule, tail placement when
//! rule four falls through, and how non-synthetic providers merge context
//! into the last user message or fall back to the system prompt. Extracted
//! from the `request_layout_checkpoint_tests` root unchanged.

use super::fixtures::{
    epoch_sections, make_assistant_message, make_tool_message, make_user_message, text_at,
};
use tauri_mcp_agent_lib::agent::llm::{
    build_request_layout, build_request_layout_with_epoch_state,
    is_custom_openai_compatible_provider, provider_uses_synthetic_session_context,
    select_last_submitted_input_message_id, synthetic_session_context_insert_index,
    SessionContextLayoutInput,
};
use tauri_mcp_agent_lib::models::chat::MessageSource;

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

/// G1.1 regression (#3393 review): when the Phase 2 rule falls through to
/// the pre-compaction tail — `insert_idx == messages.len()` with a non-empty
/// history (here a compact-summary tail: no assistant, no external request
/// tail) — the block belongs after the tail message, not before it.
#[test]
fn tail_placement_puts_block_after_last_message_when_rule_four_falls_through() {
    let messages = vec![make_user_message(
        "compact-summary-1",
        Some(MessageSource::CompactSummary),
    )];
    // Rule 4 fall-through: the insert index equals the history length.
    assert_eq!(synthetic_session_context_insert_index(&messages), 1);

    let (layout, outcome) = build_request_layout_with_epoch_state(
        "openai",
        "session-1",
        None,
        SessionContextLayoutInput {
            sections: epoch_sections("plan-v1", "10:00", None, None, None),
            compact_record_id: None,
            epoch: None,
        },
        messages,
    );

    assert!(outcome.new_epoch);
    assert_eq!(layout.messages.len(), 2);
    assert_eq!(layout.messages[0].id, "compact-summary-1");
    assert_eq!(
        layout.messages[1].id,
        "openai-session-context-compact-summary-1-0"
    );
    assert!(layout.messages[1].is_request_layout_scaffolding_message());

    // A later delta block on the same tail anchor lands after it as well.
    let (layout2, outcome2) = build_request_layout_with_epoch_state(
        "openai",
        "session-1",
        None,
        SessionContextLayoutInput {
            sections: epoch_sections("plan-v2", "10:00", None, None, None),
            compact_record_id: None,
            epoch: Some(outcome.next_state.clone()),
        },
        vec![make_user_message(
            "compact-summary-1",
            Some(MessageSource::CompactSummary),
        )],
    );

    assert!(!outcome2.new_epoch);
    assert_eq!(layout2.messages.len(), 3);
    assert_eq!(layout2.messages[0].id, "compact-summary-1");
    assert_eq!(
        layout2.messages[1].id,
        "openai-session-context-compact-summary-1-0"
    );
    assert_eq!(
        layout2.messages[2].id,
        "openai-session-context-compact-summary-1-1"
    );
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
