//! #3384 epoch-frozen session-context delta tests (#3680): one full block
//! per epoch, changed-section delta blocks, hook-turn deltas, and epoch
//! invalidation. Extracted from the `request_layout_checkpoint_tests` root
//! unchanged.

// ---------------------------------------------------------------------------
// #3384 epoch-frozen session-context deltas (acceptance 1-8, 10)
// ---------------------------------------------------------------------------

use super::fixtures::{
    epoch_sections, frozen_block, frozen_epoch, frozen_pairs, make_assistant_message,
    make_user_message, text_at,
};
use tauri_mcp_agent_lib::agent::llm::{
    build_request_layout_with_epoch_state, SessionContextLayoutInput,
};
use tauri_mcp_agent_lib::models::chat::MessageSource;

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
    // planning is a service context, so its delta renders under the services header.
    assert!(delta_text.contains("Available Tools"));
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

/// #3384 acceptance 6: an hour change re-sends only the changed
/// context-provider section — a `context_providers`-only delta without the
/// services header.
#[test]
fn hour_change_resends_only_the_changed_context_provider_section() {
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
    // hour is a context-provider section, so its delta renders without the
    // services header.
    assert!(!delta_text.contains("Available Tools"));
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

/// #3866 acceptance: a provider outside the legacy whitelist ("together")
/// now shares the epoch-frozen path — the stored frozen block survives and
/// changed sections arrive as one delta block instead of a full-SC merge
/// into the last user message.
#[test]
fn previously_non_synthetic_provider_uses_frozen_delta_blocks() {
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
            epoch: Some(epoch),
        },
        vec![make_user_message("real-user", Some(MessageSource::Ui))],
    );

    // Same epoch (compact record id unchanged, anchor present): one delta
    // block with the changed sections + hook; the frozen block is
    // re-inserted byte-identically.
    assert!(!outcome.new_epoch);
    assert_eq!(outcome.block_count, 2);
    assert_eq!(layout.messages.len(), 3);
    assert_eq!(layout.messages[0].id, "frozen-0");
    assert_eq!(
        text_at(&layout.messages[0], 0),
        "<session-context>FROZEN-frozen-0</session-context>",
        "the frozen block is re-inserted byte-identically"
    );
    assert_eq!(layout.messages[1].id, "session-context-real-user-1");
    let delta = text_at(&layout.messages[1], 0);
    for expected in ["plan-v2", "11:00", "hook-now"] {
        assert!(
            delta.contains(expected),
            "the delta must contain {expected}"
        );
    }
    assert!(!delta.contains("plan-v1"));
    assert!(delta.contains("<session-context>"));
    assert_eq!(layout.messages[2].id, "real-user");
    assert_eq!(
        layout.system_prompt.as_deref(),
        Some("system prompt"),
        "the system prompt is no longer rewritten with the full SC"
    );

    // The next request diffs against the advanced baseline: only the new
    // planning change is re-sent, as another delta block.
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
    assert!(!outcome2.new_epoch);
    assert_eq!(outcome2.block_count, 3);
    assert_eq!(layout2.messages.len(), 4);
    assert_eq!(layout2.messages[2].id, "session-context-real-user-2");
    let delta2 = text_at(&layout2.messages[2], 0);
    assert!(delta2.contains("plan-v3"));
    assert!(!delta2.contains("plan-v2"));
}
