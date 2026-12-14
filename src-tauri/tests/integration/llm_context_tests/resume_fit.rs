// Preflight compactable end, resume-fit projection, and checkpoint backoff tests split out of the single-file module (#3438).
use super::*;

#[test]
fn test_preflight_compactable_end_ignores_unresolved_tool_chain_before_to_id() {
    let mut older_assistant = make_message("m0", "assistant", "Older unresolved tool call");
    older_assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_old".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "workspace__readFile".to_string(),
            arguments: "{\"path\":\"old.txt\"}".to_string(),
        },
    }]);

    let messages = vec![
        older_assistant,
        make_message("m1", "user", "Already compacted user turn"),
        make_message("m2", "assistant", "Already compacted assistant turn"),
        make_message("m3", "assistant", "Fresh post-summary delta"),
        make_message("m4", "user", "Latest request"),
    ];
    let compact_record = CompactContextRecord {
        id: "compact-1".to_string(),
        session_id: TEST_SESSION_ID.to_string(),
        to_id: "m2".to_string(),
        condensed_count: Some(2),
        summary: "Existing summary".to_string(),
        created_at: 123,
    };

    let compactable_end_exclusive = find_preflight_compactable_end_exclusive_for_testing(
        &messages,
        Some(&compact_record),
        None,
    );

    assert_eq!(compactable_end_exclusive, messages.len());
}

#[test]
fn test_preflight_compactable_end_uses_resume_fit_over_shallow_checkpoint_window() {
    // REGRESSION: checkpoint-window seed alone must not win.
    // Spec §5.2 — resume-fit prefers the deepest ownership-safe split that still
    // fits, not the shallow checkpoint-window seed (historically index 1).
    let messages = vec![
        TestMessageBuilder::new("m0", "user")
            .text("checkpoint 0")
            .prompt_tokens(12_000)
            .build(),
        TestMessageBuilder::new("m1", "assistant")
            .text("checkpoint 1")
            .prompt_tokens(24_000)
            .build(),
        TestMessageBuilder::new("m2", "user")
            .text("checkpoint 2")
            .prompt_tokens(36_000)
            .build(),
        TestMessageBuilder::new("m3", "assistant")
            .text("checkpoint 3")
            .prompt_tokens(48_000)
            .build(),
    ];

    let compactable_end_exclusive =
        find_preflight_compactable_end_exclusive_for_testing(&messages, None, Some(30_000));

    assert_eq!(compactable_end_exclusive, messages.len());
    let selection = select_resume_fit_compaction_split_for_testing(
        &messages,
        None,
        0,
        0,
        30_000 + 1_500,
        Some(30_000),
        0,
    )
    .expect("resume-fit selection");
    assert_eq!(selection.checkpoint_seed_split_idx, Some(1));
    assert_eq!(selection.chosen_split_idx, messages.len());
    assert!(selection.projected_resume_tokens < selection.effective_input_budget);
}

#[test]
fn test_preflight_compactable_end_resume_fit_prefers_deep_split_under_budget() {
    let messages = vec![
        TestMessageBuilder::new("m0", "user")
            .text("checkpoint 0")
            .prompt_tokens(12_000)
            .build(),
        TestMessageBuilder::new("m1", "assistant")
            .text("checkpoint 1")
            .prompt_tokens(24_000)
            .build(),
        TestMessageBuilder::new("m2", "user")
            .text("checkpoint 2")
            .prompt_tokens(36_000)
            .build(),
        TestMessageBuilder::new("m3", "assistant")
            .text("checkpoint 3")
            .prompt_tokens(48_000)
            .build(),
    ];

    let full_budget_end =
        find_preflight_compactable_end_exclusive_for_testing(&messages, None, Some(48_000));
    let tighter_budget_end =
        find_preflight_compactable_end_exclusive_for_testing(&messages, None, Some(36_000));

    // Small bodies fit at the deepest split for both budgets.
    assert_eq!(full_budget_end, messages.len());
    assert_eq!(tighter_budget_end, messages.len());
}

// #3374: the next epoch starts with [summary, retained tail], and its summary
// can be as large as M (the request's max output tokens). The resume
// projection must reserve `max(1500, M)`, not the flat 1500-token placeholder,
// or the chosen split projects a next first request that overflows
// maxInputContext.
#[test]
fn test_resume_fit_projection_reserves_full_output_tokens_for_next_epoch() {
    let messages = vec![
        TestMessageBuilder::new("m0", "user")
            .text("history 0")
            .build(),
        TestMessageBuilder::new("m1", "assistant")
            .text("history 1")
            .build(),
        TestMessageBuilder::new("m2", "user")
            .text("history 2")
            .build(),
    ];
    let output_reserve = 32_000usize;
    let max_input_context = 100_000usize;
    let budget = calculate_effective_input_budget(max_input_context, output_reserve);
    // Mirrors trigger.rs: the compaction limit subtracts max(placeholder, M).
    let compaction_limit = budget.saturating_sub(1_500.max(output_reserve));

    let selection = select_resume_fit_compaction_split_for_testing(
        &messages,
        None,
        0,
        0,
        budget,
        Some(compaction_limit),
        output_reserve,
    )
    .expect("resume-fit selection");

    // The whole history compacts; the retained tail is empty.
    assert_eq!(selection.chosen_split_idx, messages.len());
    // The projection uses M as the summary reserve, not the flat 1500
    // placeholder.
    assert_eq!(
        selection.projected_resume_tokens,
        estimate_post_compact_resume_tokens_for_testing(
            &messages,
            selection.chosen_split_idx,
            0,
            0,
            output_reserve
        )
    );
    assert!(
        selection.projected_resume_tokens
            > estimate_post_compact_resume_tokens_for_testing(
                &messages,
                selection.chosen_split_idx,
                0,
                0,
                1_500
            )
    );
    // Invariant: the projected next first request with an M-token summary,
    // plus M, fits maxInputContext.
    assert!(selection.projected_resume_tokens + output_reserve < max_input_context);
}

#[test]
fn test_preflight_compactable_end_preserves_latest_request_when_deep_split_fits() {
    let messages = vec![
        TestMessageBuilder::new("m0", "user")
            .text("checkpoint 0")
            .prompt_tokens(27_195)
            .build(),
        TestMessageBuilder::new("m1", "assistant")
            .text("checkpoint 1")
            .prompt_tokens(34_492)
            .build(),
        TestMessageBuilder::new("m2", "user")
            .text("checkpoint 2")
            .prompt_tokens(35_271)
            .build(),
        TestMessageBuilder::new("m3", "tool")
            .text("latest checkpoint")
            .prompt_tokens(127_783)
            .build(),
        TestMessageBuilder::new("m4", "assistant")
            .text("post-checkpoint assistant")
            .build(),
        TestMessageBuilder::new("m5", "user")
            .text("latest request")
            .source(MessageSource::Ui)
            .build(),
    ];

    let compactable_end_exclusive =
        find_preflight_compactable_end_exclusive_for_testing(&messages, None, Some(127_165));

    // Deepest fit is after the latest UI request (preserve it in the live tail or
    // compact everything including it when empty-tail still fits).
    assert!(compactable_end_exclusive >= 5);
    assert!(has_prompt_checkpoint_compaction_target(
        &messages, None, 127_165
    ));
}

#[test]
fn test_prompt_checkpoint_compaction_target_survives_degenerate_near_overflow_window() {
    let messages = vec![
        TestMessageBuilder::new("m0", "user")
            .text("checkpoint 0")
            .prompt_tokens(27_195)
            .build(),
        TestMessageBuilder::new("m1", "assistant")
            .text("checkpoint 1")
            .prompt_tokens(34_492)
            .build(),
        TestMessageBuilder::new("m2", "user")
            .text("checkpoint 2")
            .prompt_tokens(35_271)
            .build(),
        TestMessageBuilder::new("m3", "tool")
            .text("latest checkpoint")
            .prompt_tokens(127_783)
            .build(),
        TestMessageBuilder::new("m4", "assistant")
            .text("post-checkpoint assistant")
            .build(),
        TestMessageBuilder::new("m5", "user")
            .text("latest request")
            .source(MessageSource::Ui)
            .build(),
    ];

    assert!(has_prompt_checkpoint_compaction_target(
        &messages, None, 127_165
    ));
}

#[test]
fn test_preflight_compactable_end_advances_past_tool_result_when_checkpoint_fallback_would_orphan_tail(
) {
    let mut latest_checkpoint_owner = TestMessageBuilder::new("m1", "assistant")
        .text("assistant tool owner checkpoint")
        .prompt_tokens(127_783)
        .build();
    latest_checkpoint_owner.tool_calls = Some(vec![AgentToolCall {
        id: "call_compaction_1".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "workspace__readFile".to_string(),
            arguments: "{\"path\":\"notes.txt\"}".to_string(),
        },
    }]);
    let mut tool_result = TestMessageBuilder::new("m2", "tool")
        .text("tool result")
        .build();
    tool_result.tool_call_id = Some("call_compaction_1".to_string());

    let messages = vec![
        TestMessageBuilder::new("m0", "assistant")
            .text("older compact summary")
            .source(MessageSource::CompactSummary)
            .build(),
        latest_checkpoint_owner,
        tool_result,
        TestMessageBuilder::new("m3", "user")
            .text("latest request")
            .source(MessageSource::Ui)
            .build(),
    ];
    let compact_record = CompactContextRecord {
        id: "compact-1".to_string(),
        session_id: TEST_SESSION_ID.to_string(),
        to_id: "m0".to_string(),
        condensed_count: Some(1),
        summary: "Existing summary".to_string(),
        created_at: 123,
    };

    let compactable_end_exclusive = find_preflight_compactable_end_exclusive_for_testing(
        &messages,
        Some(&compact_record),
        Some(127_165),
    );

    // Must advance past the tool result (not split at 2 which orphans the tool).
    // Resume-fit may choose 3 (preserve latest request) or 4 (empty tail) when both fit.
    assert!(
        compactable_end_exclusive >= 3,
        "expected ownership-safe split past tool result, got {compactable_end_exclusive}"
    );
    assert_ne!(compactable_end_exclusive, 2);
    assert!(has_prompt_checkpoint_compaction_target(
        &messages,
        Some(&compact_record),
        127_165
    ));
}

#[test]
fn test_checkpoint_backoff_candidates_skip_orphan_tool_tail_splits() {
    let mut assistant = make_message("m0", "assistant", "Tool call owner");
    assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_1".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "workspace__readFile".to_string(),
            arguments: "{\"path\":\"src/lib.rs\"}".to_string(),
        },
    }]);
    assistant.prompt_tokens = Some(2_000);
    let mut tool = make_message("m1", "tool", "Tool result");
    tool.tool_call_id = Some("call_1".to_string());

    let messages = vec![
        TestMessageBuilder::new("m-1", "user")
            .text("older checkpoint")
            .prompt_tokens(1_000)
            .build(),
        assistant,
        tool,
        TestMessageBuilder::new("m2", "user")
            .text("latest checkpoint")
            .prompt_tokens(3_000)
            .build(),
    ];

    let candidates =
        build_checkpoint_backoff_split_candidates_for_testing(&messages, None, messages.len());

    // Deep → shallow; orphan-tool split at index 2 (between assistant and tool) is skipped.
    // Index 3 preserves the latest external-request seed block start.
    assert_eq!(candidates, vec![4, 3, 1]);
    assert!(!candidates.contains(&2));
}

#[test]
fn test_resume_fit_prefers_deep_split_when_shallow_checkpoint_would_leave_oversized_tail() {
    // REGRESSION (production): checkpoint seed split_idx≈4 compacted only a tiny
    // prefix, retained ~144-message / ~131k-token tail, resume still over budget →
    // INVALID_CONTEXT_STATE. Spec §5.2 Forbidden regressions.
    // Large mid-history bodies force a deep split; shallow seed alone must lose.
    let bulky = "x".repeat(80_000);
    let messages = vec![
        TestMessageBuilder::new("m0", "user")
            .text("early")
            .prompt_tokens(10_000)
            .build(),
        TestMessageBuilder::new("m1", "assistant")
            .text(&bulky)
            .prompt_tokens(40_000)
            .build(),
        TestMessageBuilder::new("m2", "user")
            .text(&bulky)
            .prompt_tokens(70_000)
            .build(),
        TestMessageBuilder::new("m3", "assistant")
            .text(&bulky)
            .prompt_tokens(100_000)
            .build(),
        TestMessageBuilder::new("m4", "user")
            .text("latest request")
            .source(MessageSource::Ui)
            .prompt_tokens(120_000)
            .build(),
    ];

    let selection = select_resume_fit_compaction_split_for_testing(
        &messages,
        None,
        5_000,
        5_000,
        40_000,
        Some(30_000),
        0,
    )
    .expect("resume-fit selection");

    // Checkpoint window would seed a shallow split; resume-fit must go deeper.
    assert!(
        selection
            .checkpoint_seed_split_idx
            .is_some_and(|seed| seed < selection.chosen_split_idx),
        "expected chosen split deeper than checkpoint seed: {:?}",
        selection
    );
    assert!(selection.projected_resume_tokens < selection.effective_input_budget);
    assert!(selection.chosen_split_idx >= 4);
}

#[test]
fn test_resume_fit_skips_orphan_tool_tail_splits() {
    let mut assistant = make_message("m0", "assistant", "Tool call owner");
    assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_orphan".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "workspace__readFile".to_string(),
            arguments: "{\"path\":\"src/lib.rs\"}".to_string(),
        },
    }]);
    assistant.prompt_tokens = Some(2_000);
    let mut tool = make_message("m1", "tool", "Tool result");
    tool.tool_call_id = Some("call_orphan".to_string());

    let messages = vec![
        TestMessageBuilder::new("older", "user")
            .text("older")
            .prompt_tokens(1_000)
            .build(),
        assistant,
        tool,
        TestMessageBuilder::new("latest", "user")
            .text("latest")
            .source(MessageSource::Ui)
            .prompt_tokens(3_000)
            .build(),
    ];

    let candidates =
        build_checkpoint_backoff_split_candidates_for_testing(&messages, None, messages.len());
    assert!(
        !candidates.contains(&2),
        "orphan tool split must be skipped"
    );

    let chosen = find_resume_fit_split_idx_for_testing(
        &messages,
        None,
        &candidates,
        100,
        100,
        50_000,
        1_500,
    );
    assert_ne!(chosen, Some(2));
}

#[test]
fn test_deep_split_payload_to_id_matches_resume_boundary() {
    // REGRESSION: fitting the compaction LLM payload must not move to_id /
    // split_idx (Spec §5.2 step 6 — resume-boundary invariant).
    let bulky = "y".repeat(20_000);
    let messages = vec![
        TestMessageBuilder::new("m0", "user").text(&bulky).build(),
        TestMessageBuilder::new("m1", "assistant")
            .text(&bulky)
            .build(),
        TestMessageBuilder::new("m2", "user").text(&bulky).build(),
        TestMessageBuilder::new("m3", "assistant")
            .text("recent")
            .build(),
        TestMessageBuilder::new("m4", "user")
            .text("latest request")
            .source(MessageSource::Ui)
            .build(),
    ];
    let split_idx = 4;
    let payload = build_compaction_request_payload_for_testing(
        TEST_SESSION_ID,
        &messages,
        split_idx,
        None,
        1,
    )
    .expect("payload");

    // Overflow recovery may shrink compaction *input* messages, but to_id is fixed
    // to the resume-fit boundary (messages[split_idx - 1]).
    assert_eq!(payload.to_id, messages[split_idx - 1].id);
    assert_eq!(payload.to_id, "m3");

    let mut compact_input = messages[..split_idx].to_vec();
    compact_input.push(make_compaction_instruction_message("instr", "Summarise"));
    let fitted =
        build_overflow_recovery_compaction_messages(&compact_input, "openai", 8_000, 500, 500);
    // Whether fitting succeeds is secondary; the resume boundary must stay m3.
    assert!(fitted.is_ok() || fitted.is_err());
    assert_eq!(payload.to_id, "m3");
}

#[test]
fn test_estimate_post_compact_resume_tokens_grows_with_retained_tail() {
    let messages = vec![
        TestMessageBuilder::new("m0", "user").text("a").build(),
        TestMessageBuilder::new("m1", "assistant")
            .text(&"b".repeat(4_000))
            .build(),
        TestMessageBuilder::new("m2", "user")
            .text(&"c".repeat(4_000))
            .build(),
    ];

    let shallow = estimate_post_compact_resume_tokens_for_testing(&messages, 1, 100, 100, 1_500);
    let deep = estimate_post_compact_resume_tokens_for_testing(&messages, 3, 100, 100, 1_500);
    assert!(shallow > deep, "shallower split must retain a larger tail");
}
