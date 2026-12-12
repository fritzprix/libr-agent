// Compaction split-index selection and request payload tests split out of the single-file module (#3438).
use super::*;

#[test]
fn test_find_compaction_split_index() {
    let mut msgs = vec![];
    for i in 0..20 {
        msgs.push(make_message(&format!("msg{}", i), "user", "Short message"));
    }
    // Function always returns messages.len() — compact everything
    let idx = find_compaction_split_index(&msgs);
    assert_eq!(idx, 20);
}

#[test]
fn test_find_compaction_split_index_with_calibration() {
    let mut msgs = vec![];
    for i in 0..10 {
        let mut msg = make_message(&format!("msg{}", i), "assistant", "Test content");
        if i == 5 {
            msg.usage = Some(json!({ "totalTokens": 20000 }));
        }
        msgs.push(msg);
    }
    // Function always returns messages.len() — compact everything
    let idx = find_compaction_split_index(&msgs);
    assert_eq!(idx, 10);
}

#[test]
fn test_find_compaction_split_index_stops_before_unresolved_tool_chain() {
    let intro = make_message("m0", "user", "Need analysis");

    let mut assistant = make_message("m1", "assistant", "Calling tools");
    assistant.tool_calls = Some(vec![
        AgentToolCall {
            id: "call_A".to_string(),
            r#type: "function".to_string(),
            function: ToolCallFunction {
                name: "toolA".to_string(),
                arguments: "{}".to_string(),
            },
        },
        AgentToolCall {
            id: "call_B".to_string(),
            r#type: "function".to_string(),
            function: ToolCallFunction {
                name: "toolB".to_string(),
                arguments: "{}".to_string(),
            },
        },
    ]);

    let mut tool_result = make_message("m2", "tool", "result A");
    tool_result.tool_call_id = Some("call_A".to_string());

    let idx = find_compaction_split_index(&[intro, assistant, tool_result]);
    assert_eq!(idx, 1);
}

#[test]
fn test_find_preflight_compaction_split_index_absorbs_latest_user_turn_in_normal_path() {
    let earlier = make_message("m0", "assistant", "Earlier context");
    let latest_user = make_message("m1", "user", &"latest request ".repeat(200));

    let preview = preview_preflight_compaction_selection(&[earlier, latest_user]);
    assert_eq!(preview.compacted_ids, vec!["m0", "m1"]);
    assert!(preview.preserved_ids.is_empty());
}

#[test]
fn test_find_preflight_compaction_split_index_absorbs_latest_non_tool_turn_in_normal_path() {
    let earlier = make_message("m0", "user", "Earlier user context");
    let latest_assistant = make_message("m1", "assistant", "Latest non-tool turn");

    let preview = preview_preflight_compaction_selection(&[earlier, latest_assistant]);
    assert_eq!(preview.compacted_ids, vec!["m0", "m1"]);
    assert!(preview.preserved_ids.is_empty());
}

#[test]
fn test_find_preflight_compaction_split_index_allows_compacting_latest_tool_result() {
    let intro = make_message("m0", "user", "Need analysis");

    let mut assistant = make_message("m1", "assistant", "Calling tool");
    assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_A".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "toolA".to_string(),
            arguments: "{}".to_string(),
        },
    }]);

    let mut tool_result = make_message("m2", "tool", &"very large tool result ".repeat(200));
    tool_result.tool_call_id = Some("call_A".to_string());

    let preview = preview_preflight_compaction_selection(&[intro, assistant, tool_result]);
    assert_eq!(preview.compacted_ids, vec!["m0", "m1", "m2"]);
    assert!(preview.preserved_ids.is_empty());
}

#[test]
fn test_find_preflight_compaction_split_index_keeps_unresolved_tool_chain_tail() {
    let intro = make_message("m0", "user", "Need analysis");

    let mut assistant = make_message("m1", "assistant", "Calling tools");
    assistant.tool_calls = Some(vec![
        AgentToolCall {
            id: "call_A".to_string(),
            r#type: "function".to_string(),
            function: ToolCallFunction {
                name: "toolA".to_string(),
                arguments: "{}".to_string(),
            },
        },
        AgentToolCall {
            id: "call_B".to_string(),
            r#type: "function".to_string(),
            function: ToolCallFunction {
                name: "toolB".to_string(),
                arguments: "{}".to_string(),
            },
        },
    ]);

    let mut tool_result = make_message("m2", "tool", "result A");
    tool_result.tool_call_id = Some("call_A".to_string());

    let preview = preview_preflight_compaction_selection(&[intro, assistant, tool_result]);
    assert_eq!(preview.compacted_ids, vec!["m0"]);
    assert_eq!(preview.preserved_ids, vec!["m1", "m2"]);
}

#[test]
fn test_preview_preflight_compaction_selection_handles_empty_messages() {
    let preview = preview_preflight_compaction_selection(&[]);
    assert!(preview.compacted_ids.is_empty());
    assert!(preview.preserved_ids.is_empty());
}

#[test]
fn test_build_compaction_request_payload_returns_none_for_zero_split_idx() {
    let compact_record = CompactContextRecord {
        id: "compact-1".to_string(),
        session_id: TEST_SESSION_ID.to_string(),
        to_id: "m1".to_string(),
        condensed_count: Some(2),
        summary: "Existing summary".to_string(),
        created_at: 123,
    };

    let payload = build_compaction_request_payload_for_testing(
        TEST_SESSION_ID,
        &[],
        0,
        Some(&compact_record),
        456,
    );

    assert!(payload.is_none());
}

#[test]
fn test_build_compaction_request_payload_falls_back_when_compact_record_to_id_is_missing() {
    let messages = vec![
        make_message("m0", "user", "Earlier context"),
        make_message("m1", "assistant", "Latest context"),
    ];
    let compact_record = CompactContextRecord {
        id: "compact-1".to_string(),
        session_id: TEST_SESSION_ID.to_string(),
        to_id: "missing-message".to_string(),
        condensed_count: Some(2),
        summary: "Stale summary".to_string(),
        created_at: 123,
    };

    let payload = build_compaction_request_payload_for_testing(
        TEST_SESSION_ID,
        &messages,
        2,
        Some(&compact_record),
        456,
    )
    .expect("payload should fall back to raw-prefix compaction");

    assert_eq!(payload.message_count, 3);
    assert_eq!(payload.to_id, "m1");
    assert_eq!(payload.compacted_delta_count, 2);
    assert!(!payload.reused_prior_summary);
}

#[test]
fn test_build_compaction_request_payload_injects_latest_external_request_outside_body_window() {
    let earlier_context = make_message("m0", "assistant", "Earlier compaction body");
    let older_request = make_message("m1", "user", "Compact the older context.");
    let mut latest_request = make_message(
        "m2",
        "user",
        "After compaction, keep `src/agent/instruction.rs` and `Active Request` visible.",
    );
    latest_request.source = Some(MessageSource::Ui);

    let payload = build_compaction_request_payload_for_testing(
        TEST_SESSION_ID,
        &[earlier_context, older_request, latest_request],
        2,
        None,
        456,
    )
    .expect("payload should be built");

    assert!(
        payload
            .instruction_text
            .contains("src/agent/instruction.rs"),
        "instruction should preserve the latest external request even when it is outside the compacted body"
    );
    assert!(
        payload.instruction_text.contains("After compaction"),
        "instruction should still include the latest external request seed text outside the body window"
    );
}

#[test]
fn test_build_compaction_request_payload_incremental_path_injects_latest_external_request_outside_delta(
) {
    let messages = vec![
        make_message("m0", "user", "Already compacted user turn"),
        make_message("m1", "assistant", "Already compacted assistant turn"),
        make_message("m2", "assistant", "Delta body context before the latest request"),
        make_message("m3", "user", "Compact the active delta state first."),
        make_message("m4", "assistant", "Delta response before the latest external request"),
        TestMessageBuilder::new("m5", "user")
            .text(
                "After compaction, keep `src-tauri/src/agent/llm/completion/compaction/payload.rs` visible for the next step.",
            )
            .source(MessageSource::Ui)
            .build(),
    ];
    let compact_record = CompactContextRecord {
        id: "compact-1".to_string(),
        session_id: TEST_SESSION_ID.to_string(),
        to_id: "m1".to_string(),
        condensed_count: Some(2),
        summary: "Prior compact summary".to_string(),
        created_at: 123,
    };

    let payload = build_compaction_request_payload_for_testing(
        TEST_SESSION_ID,
        &messages,
        5,
        Some(&compact_record),
        456,
    )
    .expect("payload should be built");

    assert!(
        payload.reused_prior_summary,
        "incremental compaction path should reuse the prior summary"
    );
    assert!(
        payload
            .instruction_text
            .contains("Keep its Must sections (Target Deliverable, Working Intent, Completion Criteria, Active Request, and Required References) unless newer messages clearly replace or resolve them."),
        "incremental compaction should explicitly preserve prior Must-section anchors"
    );
    assert!(
        payload.instruction_text.contains(
            "Do not promote a Progress row to Done or check off a file-deliverable criterion unless newer messages or tool results confirm the named path was written or already exists."
        ),
        "incremental compaction should gate file-deliverable Done on write/existence evidence from newer messages or tool results"
    );
    assert!(
        payload
            .instruction_text
            .contains("check off satisfied criteria, remove only obsolete/superseded ones"),
        "incremental compaction should check off satisfied criteria instead of removing them"
    );
    assert!(
        payload
            .instruction_text
            .contains("src-tauri/src/agent/llm/completion/compaction/payload.rs"),
        "instruction should preserve the latest external request even when it is outside the incremental compacted delta"
    );
    assert!(
        payload.instruction_text.contains("After compaction"),
        "instruction should still include the latest external request seed text outside the incremental delta"
    );
}

#[test]
fn test_build_compaction_request_payload_uses_simplified_instruction_template() {
    let latest_request = TestMessageBuilder::new("m0", "user")
        .text("Keep `src-tauri/src/agent/llm/completion/compaction/instruction.rs` visible.")
        .source(MessageSource::Ui)
        .build();
    let assistant = make_message("m1", "assistant", "Reviewing the compaction template.");

    let payload = build_compaction_request_payload_for_testing(
        TEST_SESSION_ID,
        &[latest_request, assistant],
        2,
        None,
        456,
    )
    .expect("payload should be built");

    assert!(
        payload
            .instruction_text
            .contains("Write plain Markdown summary text for a later resume."),
        "instruction should open with a simpler plain-summary directive"
    );
    assert!(
        payload
            .instruction_text
            .contains("Must sections — always emit these headings"),
        "instruction should require Must sections"
    );
    assert!(
        payload
            .instruction_text
            .contains("Optional sections — omit when empty or low-value"),
        "instruction should allow omitting Optional sections"
    );
    assert!(
        payload
            .instruction_text
            .contains("Keep these section titles unchanged"),
        "instruction should still preserve parser-critical section anchors"
    );
    assert!(
        payload.instruction_text.contains("- Active Request"),
        "instruction should keep the Active Request anchor visible for downstream parsing"
    );
    assert!(
        payload.instruction_text.contains("- Working Intent"),
        "instruction should keep the Working Intent anchor visible for intent-gated Done"
    );
    assert!(
        payload.instruction_text.contains("- Target Deliverable"),
        "instruction should keep the Target Deliverable anchor visible"
    );
    assert!(
        payload.instruction_text.contains("- Completion Criteria"),
        "instruction should keep the Completion Criteria anchor visible"
    );
    assert!(
        payload
            .instruction_text
            .contains("Empty Active Request alone is never enough to mark Done"),
        "instruction should stop treating empty Active Request as a sufficient Done signal"
    );
    assert!(
        !payload.instruction_text.contains(
            "explicitly state the next action the agent should take to continue the workflow"
        ),
        "instruction should not prime continuation after the summary"
    );
    assert!(
        payload
            .instruction_text
            .contains("Always emit every Must section."),
        "instruction should require Must section emission"
    );
    assert!(
        payload
            .instruction_text
            .contains("Optional sections may be omitted when empty or low-value"),
        "instruction should explicitly allow omitting Optional sections"
    );
    assert!(
        payload
            .instruction_text
            .contains("Pause first. You are not continuing the workflow"),
        "instruction should nudge the model to stop and summarize instead of continuing execution"
    );
    assert!(
        payload
            .instruction_text
            .contains("Even if tool definitions are visible, ignore them"),
        "instruction should explicitly forbid tool use even when schemas are visible"
    );
    assert!(
        payload
            .instruction_text
            .contains("Do not emit XML, pseudo tool-call markup"),
        "instruction should block fake tool-call markup from leaking into the summary"
    );
    assert!(
        payload
            .instruction_text
            .contains("Never invent a deliverable file schema"),
        "instruction should forbid inventing deliverable schemas while allowing fact snippets"
    );
    assert!(
        payload.instruction_text.contains(
            "when a phase or criterion requires a named on-disk file deliverable, mark Done or check it off only if conversation or tool results confirm that path was written or already exists"
        ),
        "instruction should gate file-deliverable Done on tool/conversation evidence, not non-file milestones"
    );
    assert!(
        payload.instruction_text.contains(
            "Check off criteria that are already satisfied; remove only criteria that are obsolete or superseded"
        ),
        "instruction should check off satisfied criteria and only remove obsolete ones"
    );
    assert!(
        payload
            .instruction_text
            .contains("label any data snippet as working notes"),
        "instruction should keep collected values as working notes, not file contracts"
    );
    assert!(
        payload
            .instruction_text
            .contains("treat that file as source of truth"),
        "instruction should prefer existing output files over redesigned example bodies"
    );
    assert!(
        payload
            .instruction_text
            .contains("Fill or verify Must sections from these seeds"),
        "instruction should frame seeds as Must gap-fill, not optional hints"
    );
    assert!(
        !payload.instruction_text.contains("Compression rules:"),
        "instruction should drop the older verbose compression block label"
    );
    assert!(
        !payload
            .instruction_text
            .contains("Preservation hints for this compaction input:"),
        "instruction should drop the older verbose hint wrapper"
    );
    assert!(
        !payload
            .instruction_text
            .contains("You do not need to emit every possible section."),
        "instruction should no longer allow omitting Must sections"
    );
    assert!(
        !payload
            .instruction_text
            .contains("Omit empty or low-value sections, and keep short sections brief."),
        "instruction should not blanket-omit empty Must sections"
    );
}

#[test]
fn test_build_compaction_request_payload_renders_planning_seeds_and_path_safe_references() {
    let long_path = format!(
        "src-tauri/src/agent/llm/completion/compaction/{}/path_safe_truncation_check.rs",
        "deep/".repeat(40).trim_end_matches('/')
    );
    assert!(
        long_path.chars().count() > 160,
        "fixture path must exceed prose truncate limit (got {})",
        long_path.chars().count()
    );

    let request_text = format!(
        "Keep `{}` visible while finishing the release notes.",
        long_path
    );
    let latest_request = TestMessageBuilder::new("m0", "user")
        .text(&request_text)
        .source(MessageSource::Ui)
        .build();
    let assistant = make_message("m1", "assistant", "Reviewing the long path.");

    let payload = build_compaction_request_payload_with_planning_for_testing(
        TEST_SESSION_ID,
        &[latest_request, assistant],
        2,
        None,
        456,
        CompactionPlanningSeeds {
            goal: Some("Ship RELEASE.md".to_string()),
            todos: vec!["[ ] Draft release notes".to_string()],
        },
    )
    .expect("payload should be built");

    assert!(
        payload.instruction_text.contains("Goal seed"),
        "instruction should render the prepare-time goal seed"
    );
    assert!(
        payload.instruction_text.contains("Ship RELEASE.md"),
        "instruction should include the goal text"
    );
    assert!(
        payload.instruction_text.contains("Todo snapshot seed"),
        "instruction should render the prepare-time todo snapshot"
    );
    assert!(
        payload.instruction_text.contains("[ ] Draft release notes"),
        "instruction should include todo bullets"
    );
    assert!(
        payload.instruction_text.contains(&long_path),
        "Required References seed must keep path-like bullets intact beyond the 160-char prose truncate"
    );
}

#[test]
fn test_build_compaction_request_payload_places_instruction_as_final_tail_message() {
    let user = TestMessageBuilder::new("m0", "user")
        .text("Please finish the report.")
        .source(MessageSource::Ui)
        .build();
    let assistant = make_message("m1", "assistant", "Drafting the report.");

    let payload = build_compaction_request_payload_for_testing(
        TEST_SESSION_ID,
        &[user, assistant],
        2,
        None,
        789,
    )
    .expect("payload should be built");

    assert_eq!(payload.message_count, 3);
    assert!(
        !payload.instruction_text.is_empty(),
        "compaction instruction must be present as the synthetic tail user turn"
    );
    assert!(
        payload
            .instruction_text
            .contains("Even if tool definitions are visible, ignore them"),
        "tail instruction must keep tools visible while forbidding tool use"
    );
}
