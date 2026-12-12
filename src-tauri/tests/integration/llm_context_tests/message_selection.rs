// Message selection, batching, and context settings tests split out of the single-file module (#3438).
use super::*;

#[test]
fn test_batch_tool_calls_in_messages() {
    let mut msg = make_message("m1", "assistant", "Many tools");
    let mut tool_calls = vec![];
    for i in 0..5 {
        tool_calls.push(AgentToolCall {
            id: format!("call_{}", i),
            r#type: "function".to_string(),
            function: ToolCallFunction {
                name: "tool".to_string(),
                arguments: "{}".to_string(),
            },
        });
    }
    msg.tool_calls = Some(tool_calls);

    let msgs = vec![msg];
    let batched = batch_tool_calls_in_messages(&msgs, 3);

    assert_eq!(batched.len(), 2);
    assert_eq!(batched[0].id, "m1_batch_0");
    assert_eq!(batched[1].id, "m1_batch_1");
}

#[test]
fn test_select_recent_messages_fifo_keeps_last_n_messages() {
    let msgs = vec![
        make_message("msg0", "user", "zero"),
        make_message("msg1", "assistant", "one"),
        make_message("msg2", "user", "two"),
        make_message("msg3", "assistant", "three"),
    ];

    let selected = select_recent_messages_fifo(&msgs, "gemini", 2, 100);
    assert_eq!(selected.len(), 2);
    assert_eq!(selected[0].id, "msg2");
    assert_eq!(selected[1].id, "msg3");
}

#[test]
fn test_select_recent_messages_fifo_falls_back_to_latest_non_tool_message() {
    let mut assistant = make_message("assistant-1", "assistant", "tool call");
    assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call_1".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "tool".to_string(),
            arguments: "{}".to_string(),
        },
    }]);

    let mut tool = make_message("tool-1", "tool", "tool result");
    tool.tool_call_id = Some("call_1".to_string());

    let selected = select_recent_messages_fifo(&[assistant.clone(), tool], "gemini", 1, 100);
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].id, assistant.id);
}

#[test]
fn test_estimate_text_tokens_grows_with_input_size() {
    let short = estimate_text_tokens("Hello");
    let long = estimate_text_tokens(&"Hello world ".repeat(20));

    assert!(short > 0);
    assert!(long > short);
}

#[test]
fn test_uses_compaction_strategy_only_for_compact_mode() {
    assert!(uses_compaction_strategy("compact"));
    assert!(!uses_compaction_strategy("window"));
}

#[test]
fn test_resolve_context_management_settings_prefers_direct_keys_over_legacy_blob() {
    let legacy = json!({
        "contextStrategy": "compact",
        "windowSize": 20,
        "maxInputContext": 49152,
        "toolCallGroupVisibleCount": 4
    });
    let mut direct = HashMap::new();
    direct.insert("maxInputContext".to_string(), json!(131072));
    direct.insert("toolCallGroupVisibleCount".to_string(), json!(8));

    let settings = resolve_context_management_settings(Some(&legacy), &direct);

    assert_eq!(settings.context_strategy(), "compact");
    assert_eq!(settings.window_size(), 20);
    assert_eq!(settings.max_input_context(), 131072);
    assert_eq!(settings.tool_call_group_visible_count(), 8);
}

#[test]
fn test_calculate_context_safety_margin() {
    assert_eq!(calculate_context_safety_margin(10_000), 1024);
    assert_eq!(calculate_context_safety_margin(100_000), 5000);
    assert_eq!(calculate_context_safety_margin(500_000), 8192);
}
