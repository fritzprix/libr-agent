// Incomplete tool-chain normalization and same-tail compaction tests split out of the single-file module (#3438).
use super::*;

#[test]
fn test_preflight_compaction_split_after_removing_incomplete_tool_chains() {
    let intro = make_message("m0", "user", "Need analysis");

    let mut stale_assistant = make_message("m1", "assistant", "Old stale tool call");
    stale_assistant.tool_calls = Some(vec![AgentToolCall {
        id: "stale_call".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "toolA".to_string(),
            arguments: "{}".to_string(),
        },
    }]);

    let mut current_assistant = make_message("m2", "assistant", "Current resolved tool call");
    current_assistant.tool_calls = Some(vec![AgentToolCall {
        id: "current_call".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "toolB".to_string(),
            arguments: "{}".to_string(),
        },
    }]);

    let mut current_tool = make_message("m3", "tool", &"very large tool result ".repeat(200));
    current_tool.tool_call_id = Some("current_call".to_string());

    let cleaned = remove_incomplete_tool_chains(vec![
        intro,
        stale_assistant,
        current_assistant,
        current_tool,
    ]);

    let preview = preview_preflight_compaction_selection(&cleaned);
    assert_eq!(preview.compacted_ids, vec!["m0", "m1", "m2", "m3"]);
    assert!(preview.preserved_ids.is_empty());
}

#[test]
fn test_normalize_request_messages_removes_stale_incomplete_tool_chains_before_compaction() {
    let intro = make_message("m0", "user", "Need analysis");

    let mut stale_assistant = make_message("m1", "assistant", "Old stale tool call");
    stale_assistant.tool_calls = Some(vec![AgentToolCall {
        id: "stale_call".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "toolA".to_string(),
            arguments: "{}".to_string(),
        },
    }]);

    let mut current_assistant = make_message("m2", "assistant", "Current resolved tool call");
    current_assistant.tool_calls = Some(vec![AgentToolCall {
        id: "current_call".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "toolB".to_string(),
            arguments: "{}".to_string(),
        },
    }]);

    let mut current_tool = make_message("m3", "tool", &"very large tool result ".repeat(200));
    current_tool.tool_call_id = Some("current_call".to_string());

    let normalized = normalize_request_messages(vec![
        intro,
        stale_assistant,
        current_assistant,
        current_tool,
    ]);

    assert_eq!(normalized.len(), 4);
    assert_eq!(normalized[0].id, "m0");
    assert_eq!(normalized[1].id, "m1");
    assert!(normalized[1].tool_calls.is_none());
    assert_eq!(normalized[2].id, "m2");
    assert_eq!(normalized[3].id, "m3");
    let preview = preview_preflight_compaction_selection(&normalized);
    assert_eq!(preview.compacted_ids, vec!["m0", "m1", "m2", "m3"]);
    assert!(preview.preserved_ids.is_empty());
}

#[test]
fn test_same_tail_compaction_allows_retry_when_no_compact_summary_exists() {
    let messages = vec![
        make_message("m0", "assistant", "Earlier context"),
        make_message("m1", "user", "Latest request"),
    ];

    assert!(!should_skip_same_tail_compaction(&messages, None, 1));
}

#[test]
fn test_same_tail_compaction_allows_follow_up_compaction_after_summary_injection() {
    let summary =
        make_compact_summary_message("compact-summary-test", "assistant", "Compacted summary");

    let messages = vec![
        summary,
        make_message("m1", "assistant", "Large preserved context"),
        make_message("m2", "user", "Latest request"),
    ];

    assert!(!should_skip_same_tail_compaction(&messages, None, 2));
}

#[test]
fn test_same_tail_compaction_does_not_skip_latest_request_after_summary() {
    let summary =
        make_compact_summary_message("compact-summary-test", "assistant", "Compacted summary");

    let messages = vec![summary, make_message("m1", "user", "Latest request")];

    assert!(!should_skip_same_tail_compaction(&messages, None, 2));
}

#[test]
fn test_remove_incomplete_tool_chains() {
    let mut msg1 = make_message("m1", "assistant", "I will call tools");
    msg1.tool_calls = Some(vec![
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

    let mut msg2 = make_message("m2", "tool", "result A");
    msg2.tool_call_id = Some("call_A".to_string());

    let cleaned = remove_incomplete_tool_chains(vec![msg1, msg2]);
    assert_eq!(cleaned.len(), 2);

    let cleaned_assistant = &cleaned[0];
    assert_eq!(cleaned_assistant.tool_calls.as_ref().unwrap().len(), 1);
    assert_eq!(
        cleaned_assistant.tool_calls.as_ref().unwrap()[0].id,
        "call_A"
    );
}

#[test]
fn test_remove_incomplete_tool_chains_preserves_stable_prefix_before_unstable_suffix() {
    let mut stable_assistant = make_message("m1", "assistant", "Completed tools");
    stable_assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_A".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "toolA".to_string(),
            arguments: "{}".to_string(),
        },
    }]);

    let mut stable_tool = make_message("m2", "tool", "result A");
    stable_tool.tool_call_id = Some("call_A".to_string());

    let mut unstable_assistant = make_message("m3", "assistant", "Pending tools");
    unstable_assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_B".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "toolB".to_string(),
            arguments: "{}".to_string(),
        },
    }]);

    let cleaned = remove_incomplete_tool_chains(vec![
        stable_assistant.clone(),
        stable_tool.clone(),
        unstable_assistant,
    ]);

    assert_eq!(cleaned.len(), 3);
    assert_eq!(
        cleaned[0].tool_calls.as_ref().map(|calls| calls.len()),
        Some(1)
    );
    assert_eq!(cleaned[1].tool_call_id.as_deref(), Some("call_A"));
    assert!(cleaned[2].tool_calls.is_none());
}

#[test]
fn test_remove_incomplete_tool_chains_drops_orphan_tool_from_unstable_suffix_tail() {
    let mut stable_assistant = make_message("m1", "assistant", "Completed tools");
    stable_assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_A".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "toolA".to_string(),
            arguments: "{}".to_string(),
        },
    }]);

    let mut stable_tool = make_message("m2", "tool", "result A");
    stable_tool.tool_call_id = Some("call_A".to_string());

    let mut orphan_tool = make_message("m3", "tool", "orphan result");
    orphan_tool.tool_call_id = Some("missing_call".to_string());

    let cleaned = remove_incomplete_tool_chains(vec![
        stable_assistant.clone(),
        stable_tool.clone(),
        orphan_tool,
    ]);

    assert_eq!(cleaned.len(), 2);
    assert_eq!(cleaned[0].id, stable_assistant.id);
    assert_eq!(cleaned[1].id, stable_tool.id);
}

#[test]
fn test_merge_consecutive_user_messages_preserves_first_id_and_appends_content() {
    let earlier_user = make_message("m1", "user", "Earlier user");
    let middle_user = make_message("m2", "user", "Should stay separate");
    let assistant = make_message("m3", "assistant", "Assistant reply");
    let trailing_user_a = make_message("m4", "user", "Latest user A");
    let trailing_user_b = make_message("m5", "user", "Latest user B");

    let merged = merge_consecutive_user_messages(vec![
        earlier_user,
        middle_user,
        assistant,
        trailing_user_a,
        trailing_user_b,
    ]);

    assert_eq!(merged.len(), 4);
    assert_eq!(merged[0].id, "m1");
    assert_eq!(merged[1].id, "m2");
    assert_eq!(merged[2].id, "m3");
    assert_eq!(merged[3].id, "m4");
    assert_eq!(
        text_content_parts(&merged[3]),
        vec!["Latest user A\n\n---\n\nLatest user B"]
    );
}

#[test]
fn test_merge_consecutive_user_messages_preserves_non_trailing_sequence_boundaries() {
    let user_a = make_message("m1", "user", "User A");
    let user_b = make_message("m2", "user", "User B");
    let assistant = make_message("m3", "assistant", "Assistant");

    let merged = merge_consecutive_user_messages(vec![user_a, user_b, assistant]);

    assert_eq!(merged.len(), 3);
    assert_eq!(merged[0].id, "m1");
    assert_eq!(merged[1].id, "m2");
    assert_eq!(merged[2].id, "m3");
}
