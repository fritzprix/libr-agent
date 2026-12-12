// Conservative trimming, compact summary building, and validation tests split out of the single-file module (#3438).
use super::*;

#[test]
fn test_trim_messages_to_fit_conservative_limit_drops_oldest_messages_until_fit() {
    let summary =
        make_compact_summary_message("compact-summary-1", "assistant", &"summary ".repeat(700));
    let older = make_message("older", "assistant", &"older context ".repeat(250));
    let newest = make_message("newest", "user", "Newest actionable turn");
    let preserved_ratio = Some(0.25);
    let limit = 250;

    let trimmed = trim_messages_to_fit_conservative_limit(
        &[summary.clone(), older, newest.clone()],
        "gemini",
        limit,
        10,
        5,
        preserved_ratio,
    );

    assert_eq!(trimmed.len(), 2);
    assert_eq!(trimmed[0].id, "older");
    assert_eq!(trimmed[1].id, newest.id);
    assert!(
        calculate_conservative_preflight_prompt_tokens(&trimmed, 10, 5, preserved_ratio) < limit
    );
}

#[test]
fn test_trim_messages_to_fit_conservative_limit_preserves_resolved_tool_chain() {
    let mut assistant = make_message("assistant", "assistant", "Calling tool");
    assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_1".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "toolA".to_string(),
            arguments: "{}".to_string(),
        },
    }]);
    let mut tool_result = make_message("tool", "tool", "Tool result");
    tool_result.tool_call_id = Some("call_1".to_string());
    let newest = make_message("newest", "user", "Newest user turn");

    let trimmed = trim_messages_to_fit_conservative_limit(
        &[assistant.clone(), tool_result.clone(), newest.clone()],
        "gemini",
        usize::MAX,
        10,
        5,
        None,
    );

    assert_eq!(trimmed.len(), 3);
    assert_eq!(trimmed[0].id, assistant.id);
    assert_eq!(trimmed[1].id, tool_result.id);
    assert_eq!(trimmed[2].id, newest.id);
}

#[test]
fn test_truncate_single_oversized_message_to_fit_conservative_limit_truncates_user_text() {
    let oversized = make_message("user-1", "user", &"very large latest request ".repeat(600));
    let limit = 600;

    let truncated = truncate_single_oversized_message_to_fit_conservative_limit(
        std::slice::from_ref(&oversized),
        limit,
        10,
        5,
        None,
    );

    assert_eq!(truncated.len(), 1);
    assert_ne!(
        estimate_tokens_bpe(&truncated[0]),
        estimate_tokens_bpe(&oversized)
    );
    let MCPContent::Text { text, .. } = &truncated[0].content[0] else {
        panic!("expected text content");
    };
    assert!(text.contains("...[truncated for context fit]..."));
    assert!(calculate_conservative_preflight_prompt_tokens(&truncated, 10, 5, None) < limit);
}

#[test]
fn test_truncate_single_oversized_message_to_fit_conservative_limit_skips_assistant_tool_call_message(
) {
    let mut assistant = make_message("assistant-1", "assistant", "Calling tool");
    assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_1".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "toolA".to_string(),
            arguments: "{}".to_string(),
        },
    }]);

    let truncated = truncate_single_oversized_message_to_fit_conservative_limit(
        &[assistant.clone()],
        100,
        10,
        5,
        None,
    );

    assert_eq!(truncated.len(), 1);
    assert_eq!(
        estimate_tokens_bpe(&truncated[0]),
        estimate_tokens_bpe(&assistant)
    );
    assert!(truncated[0].tool_calls.is_some());
    assert_eq!(truncated[0].role, assistant.role);
}

#[test]
fn test_fit_compaction_request_messages_to_limit_rejects_lossy_multi_message_trimming() {
    let summary =
        make_compact_summary_message("compact-summary-1", "assistant", &"summary ".repeat(700));
    let older = make_message("older", "assistant", &"older context ".repeat(250));
    let newest = make_message("newest", "user", "Newest actionable turn");
    let limit = calculate_conservative_preflight_prompt_tokens(
        &[summary.clone(), newest.clone()],
        10,
        5,
        None,
    ) + 1;

    let error = fit_compaction_request_messages_to_limit(
        &[summary.clone(), older, newest.clone()],
        "gemini",
        limit,
        10,
        5,
    )
    .expect_err("compaction-fit should fail instead of dropping older raw history");

    assert!(error.contains("without lossy cache-aligned trimming"));
}

#[test]
fn test_fit_compaction_request_messages_to_limit_rejects_summary_only_payload() {
    let summary =
        make_compact_summary_message("compact-summary-1", "assistant", &"summary ".repeat(700));
    let delta = make_message("delta", "user", "Fresh delta that will be dropped");

    let error = fit_compaction_request_messages_to_limit(&[summary, delta], "gemini", 80, 10, 5)
        .expect_err("compaction should fail instead of summarizing only the prior summary");

    assert!(
        error.contains("prior compact summary anchor") || error.contains("effective context limit")
    );
}

#[test]
fn test_fit_compaction_request_messages_to_limit_truncates_single_raw_message() {
    let oversized = make_message("user-1", "user", &"very large compact input ".repeat(600));

    let fitted = fit_compaction_request_messages_to_limit(
        std::slice::from_ref(&oversized),
        "openai",
        600,
        10,
        5,
    )
    .expect("single raw message should be truncated to fit compaction request");

    assert_eq!(fitted.len(), 1);
    assert_ne!(
        estimate_tokens_bpe(&fitted[0]),
        estimate_tokens_bpe(&oversized)
    );
    let MCPContent::Text { text, .. } = &fitted[0].content[0] else {
        panic!("expected text content");
    };
    assert!(text.contains("...[truncated for context fit]..."));
}

#[test]
fn test_build_compact_summary_text_includes_recent_tool_snapshot() {
    let mut assistant = make_message("assistant-1", "assistant", "Writing file");
    assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_write".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "workspace__writeFile".to_string(),
            arguments: "{\"path\":\"src/app.tsx\",\"content\":\"updated\"}".to_string(),
        },
    }]);

    let mut tool = make_message("tool-1", "tool", "Successfully wrote src/app.tsx");
    tool.tool_call_id = Some("call_write".to_string());

    let summary = build_compact_summary_text("User asked for an update.", &[assistant, tool]);

    assert!(summary.contains("## Compacted Context"));
    assert!(!summary.contains("## Continue From Below"));
    assert!(!summary.contains("Continue from there."));
    assert!(summary.contains("### Recent Tool Call Snapshot (latest 5)"));
    assert!(summary.contains("workspace__writeFile(content=updated, path=src/app.tsx) -> success: Successfully wrote src/app.tsx"));
}

#[test]
fn test_build_compact_summary_text_limits_snapshot_to_latest_five_completed_tool_calls() {
    let mut messages = Vec::new();

    for index in 0..6 {
        let mut assistant =
            make_message(&format!("assistant-{index}"), "assistant", "Calling tool");
        assistant.tool_calls = Some(vec![AgentToolCall {
            id: format!("call_{index}"),
            r#type: "function".to_string(),
            function: ToolCallFunction {
                name: "workspace__writeFile".to_string(),
                arguments: format!("{{\"path\":\"file-{index}.txt\"}}"),
            },
        }]);
        messages.push(assistant);

        let mut tool = make_message(
            &format!("tool-{index}"),
            "tool",
            &format!("Wrote file-{index}.txt"),
        );
        tool.tool_call_id = Some(format!("call_{index}"));
        messages.push(tool);
    }

    let summary = build_compact_summary_text("Compacted summary", &messages);

    assert!(!summary.contains("file-0.txt"));
    assert!(summary.contains("file-1.txt"));
    assert!(summary.contains("file-5.txt"));
}

#[test]
fn test_backend_compact_summary_clamp_uses_wrapped_token_budget() {
    let compacted_messages = vec![
        make_message(
            "user-1",
            "user",
            "Need a concise recap of the ongoing contract review.",
        ),
        make_message(
            "assistant-1",
            "assistant",
            "I will inspect the file and compare terms.",
        ),
    ];
    let expected_hard_limit_tokens = 13_107;
    let mut oversized_summary = "A ".repeat(80_000);
    let mut wrapped_summary = build_compact_summary_message_for_messages(
        TEST_SESSION_ID,
        &oversized_summary,
        &compacted_messages,
        0,
    );
    while estimate_tokens_bpe(&wrapped_summary) <= expected_hard_limit_tokens {
        oversized_summary.push_str(&"A ".repeat(20_000));
        wrapped_summary = build_compact_summary_message_for_messages(
            TEST_SESSION_ID,
            &oversized_summary,
            &compacted_messages,
            0,
        );
    }

    let result = clamp_compact_summary_to_context_limit(
        TEST_SESSION_ID,
        &oversized_summary,
        &compacted_messages,
        131_072,
    );

    assert!(result.was_clamped);
    assert_eq!(result.hard_limit_tokens, expected_hard_limit_tokens);

    let clamped_message = build_compact_summary_message_for_messages(
        TEST_SESSION_ID,
        &result.summary,
        &compacted_messages,
        0,
    );
    assert!(estimate_tokens_bpe(&clamped_message) <= result.hard_limit_tokens);
    assert!(result.original_estimated_tokens > result.hard_limit_tokens);
}

#[test]
fn test_validate_compact_summary_accepts_long_unstructured_summary() {
    let summary = "The agent inspected the failing build path, compared the recent compiler output, identified the namespace mismatch in main.cpp, confirmed the renderer z-buffer access bug, and noted that the next step is applying the remaining fixes before rebuilding."
        .to_string();

    let result = validate_compact_summary_for_testing(&summary, 8);

    assert!(result.is_ok());
}

#[test]
fn test_validate_compact_summary_rejects_short_summary_for_large_compaction() {
    let result = validate_compact_summary_for_testing("Too short to be useful.", 8);

    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .contains("Compaction summary was too short"));
}

#[test]
fn test_compaction_fallback_artifact_relative_path_uses_compaction_tool_results_dir() {
    let path = compaction_fallback_artifact_relative_path_for_testing(
        TEST_SESSION_ID,
        "message:with spaces",
        1_717_060_000_000,
    );

    assert!(path.starts_with(".libragent/tool-results/compaction/"));
    assert!(path.ends_with(".md"));
    assert!(!path.contains(' '));
    assert!(!path.contains(':'));
}

#[test]
fn test_build_compaction_hard_fallback_summary_includes_sections_and_artifact_guidance() {
    let messages = vec![
        TestMessageBuilder::new("user-fallback", "user")
            .text(
                "Investigate compaction failures in src-tauri/src/agent/session_manager/compact.rs",
            )
            .source(MessageSource::Ui)
            .build(),
        {
            let mut assistant = make_message(
                "assistant-fallback",
                "assistant",
                "Running workspace__readFile",
            );
            assistant.tool_calls = Some(vec![AgentToolCall {
                id: "call_fallback".to_string(),
                r#type: "function".to_string(),
                function: ToolCallFunction {
                    name: "workspace__readFile".to_string(),
                    arguments: "{\"path\":\"src-tauri/src/agent/session_manager/compact.rs\"}"
                        .to_string(),
                },
            }]);
            assistant
        },
        {
            let mut tool = make_message(
                "tool-fallback",
                "tool",
                "Opened src-tauri/src/agent/session_manager/compact.rs and found repeated summary retry failures.",
            );
            tool.tool_call_id = Some("call_fallback".to_string());
            tool
        },
    ];

    let summary = build_compaction_hard_fallback_summary_for_testing(
        &messages,
        ".libragent/tool-results/compaction/fallback-123.md",
        "tool-fallback",
        7,
        CompactionRecoveryPhase::DegradedTools,
        3,
        "Compaction summary was too short: got 41 chars.",
    );

    assert!(summary.contains("### Target Deliverable"));
    assert!(summary.contains("### Completion Criteria"));
    assert!(summary.contains("### Active Request"));
    assert!(summary.contains("### Required References"));
    assert!(summary.contains("### Current State"));
    assert!(summary.contains("### Recent Tool Results"));
    assert!(summary.contains("### Next Actions"));
    assert!(summary.contains("### Fallback Note"));
    assert!(summary.contains(".libragent/tool-results/compaction/fallback-123.md"));
    assert!(summary.contains("Open `.libragent/tool-results/compaction/fallback-123.md`"));
    assert!(summary.contains("Auto-saved via fallback summary"));
    assert!(
        !summary.contains("### Working Intent"),
        "fallback builder should defer Working Intent to ensure_must_and_intent_sections"
    );

    let ensured = tauri_mcp_agent_lib::agent::llm::completion::ensure_intent_sections_in_summary(
        &summary, &messages,
    );
    assert!(ensured.contains("### Working Intent"));
    assert!(ensured.contains("### Recent User Requests"));
    assert!(ensured.contains("### Target Deliverable"));
    assert!(ensured.contains("### Completion Criteria"));
    assert!(ensured.contains("Investigate compaction failures"));
}

#[test]
fn test_clear_message_prompt_token_checkpoint_clears_direct_and_usage_truth() {
    let mut message = TestMessageBuilder::new("m-usage", "assistant")
        .text("checkpoint")
        .build();
    message.prompt_tokens = Some(12_345);
    message.usage = Some(json!({
        "promptTokens": 67_890,
        "completionTokens": 321
    }));

    assert!(clear_message_prompt_token_checkpoint_for_testing(
        &mut message
    ));
    assert_eq!(message.prompt_tokens_value(), None);
    assert_eq!(
        message
            .usage
            .as_ref()
            .and_then(|usage| usage.get("completionTokens"))
            .and_then(|value| value.as_u64()),
        Some(321)
    );
}

#[test]
fn test_build_compact_summary_text_caps_long_argument_preview() {
    let mut assistant = make_message("assistant-long", "assistant", "Writing file");
    assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_long".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "workspace__writeFile".to_string(),
            arguments: format!(
                "{{\"content\":\"{}\",\"path\":\"src/huge.ts\"}}",
                "a".repeat(300)
            ),
        },
    }]);

    let mut tool = make_message("tool-long", "tool", "Wrote src/huge.ts");
    tool.tool_call_id = Some("call_long".to_string());

    let summary = build_compact_summary_text("Compacted summary", &[assistant, tool]);

    assert!(summary.contains("workspace__writeFile("));
    assert!(summary.contains("path=src/huge.ts"));
    assert!(!summary.contains(&"a".repeat(150)));
}

#[test]
fn test_build_compact_summary_message_for_messages_reuses_normal_request_wrapper() {
    let mut assistant = make_message("assistant-shared", "assistant", "Running command");
    assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_shared".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "workspace__runCommand".to_string(),
            arguments: "{\"command\":\"git status\"}".to_string(),
        },
    }]);

    let mut tool = make_message("tool-shared", "tool", "On branch dev/0.7.x");
    tool.tool_call_id = Some("call_shared".to_string());

    let summary_message = build_compact_summary_message_for_messages(
        "test-session",
        "Earlier work was summarized.",
        &[assistant, tool],
        42,
    );

    assert_eq!(summary_message.id, "compact-summary-test-session");
    assert_eq!(summary_message.role, "assistant");
    assert_eq!(summary_message.source, Some(MessageSource::CompactSummary));

    let MCPContent::Text { text, .. } = &summary_message.content[0] else {
        panic!("expected compact summary text");
    };
    assert!(text.contains("## Compacted Context"));
    assert!(!text.contains("## Continue From Below"));
    assert!(!text.contains("Continue from there."));
    assert!(text.contains("### Recent Tool Call Snapshot (latest 5)"));
    assert!(
        text.contains("workspace__runCommand(command=git status) -> success: On branch dev/0.7.x")
    );
}
