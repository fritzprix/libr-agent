// Soft-block, ephemeral, and shell-duration streak tests.
//
// Test bodies moved verbatim from the former monolith (#3444).
use super::harness::*;

#[test]
fn soft_blocks_fill_offset_gap_until_hard_break() {
    // threshold=3, offset=3 → soft at 3/4/5, hard at 6. Counts in the gap must not execute.
    let repeated_args = r#"{"include_checked":true}"#;
    let status = "Planning state snapshot";
    let threshold = 3;
    let offset = 3;
    let loop_prevention = "Loop prevention: 'planning__getCurrentState' was called 3 times with identical parameters and the same successful result.\n\nThis call was blocked.";

    let eval = |msgs: &[Message], call: &ToolCall| {
        let call_signature_by_id = build_tool_call_indices(msgs);
        evaluate_circuit_breaker_action(
            msgs,
            call,
            &call_signature_by_id,
            threshold,
            offset,
            &WaitPreventionSettings::default(),
        )
    };

    let mut messages = vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(vec![test_tool_call(
                "tc-1",
                "planning__getCurrentState",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-1",
            "tool",
            None,
            Some("tc-1"),
            None,
            status,
            Some(false),
        ),
        test_message(
            "assistant-2",
            "assistant",
            Some(vec![test_tool_call(
                "tc-2",
                "planning__getCurrentState",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-2",
            "tool",
            None,
            Some("tc-2"),
            None,
            status,
            Some(false),
        ),
    ];

    assert_eq!(
        eval(
            &messages,
            &test_tool_call("tc-3", "planning__getCurrentState", repeated_args)
        ),
        Some(CircuitBreakerAction::NaturalRecoverySuccess {
            count: 3,
            tool_name: "planning__getCurrentState".to_string(),
            args: repeated_args.to_string(),
        })
    );

    messages.push(test_message(
        "assistant-3",
        "assistant",
        Some(vec![test_tool_call(
            "tc-3",
            "planning__getCurrentState",
            repeated_args,
        )]),
        None,
        None,
        "",
        None,
    ));
    messages.push(test_message(
        "tool-3",
        "tool",
        None,
        Some("tc-3"),
        Some(serde_json::json!({
            "toolError": true,
            "structuredContent": { "loopPrevention": true },
            "loopPrevention": true
        })),
        loop_prevention,
        Some(true),
    ));

    assert_eq!(
        eval(
            &messages,
            &test_tool_call("tc-4", "planning__getCurrentState", repeated_args)
        ),
        Some(CircuitBreakerAction::NaturalRecoverySuccess {
            count: 4,
            tool_name: "planning__getCurrentState".to_string(),
            args: repeated_args.to_string(),
        }),
        "4th identical call in the offset gap must Soft-block"
    );

    messages.push(test_message(
        "assistant-4",
        "assistant",
        Some(vec![test_tool_call(
            "tc-4",
            "planning__getCurrentState",
            repeated_args,
        )]),
        None,
        None,
        "",
        None,
    ));
    messages.push(test_message(
        "tool-4",
        "tool",
        None,
        Some("tc-4"),
        Some(serde_json::json!({
            "toolError": true,
            "structuredContent": { "loopPrevention": true },
            "loopPrevention": true
        })),
        loop_prevention,
        Some(true),
    ));

    assert_eq!(
        eval(
            &messages,
            &test_tool_call("tc-5", "planning__getCurrentState", repeated_args)
        ),
        Some(CircuitBreakerAction::NaturalRecoverySuccess {
            count: 5,
            tool_name: "planning__getCurrentState".to_string(),
            args: repeated_args.to_string(),
        }),
        "5th identical call in the offset gap must Soft-block"
    );

    messages.push(test_message(
        "assistant-5",
        "assistant",
        Some(vec![test_tool_call(
            "tc-5",
            "planning__getCurrentState",
            repeated_args,
        )]),
        None,
        None,
        "",
        None,
    ));
    messages.push(test_message(
        "tool-5",
        "tool",
        None,
        Some("tc-5"),
        Some(serde_json::json!({
            "toolError": true,
            "structuredContent": { "loopPrevention": true },
            "loopPrevention": true
        })),
        loop_prevention,
        Some(true),
    ));

    assert_eq!(
        eval(
            &messages,
            &test_tool_call("tc-6", "planning__getCurrentState", repeated_args)
        ),
        Some(CircuitBreakerAction::HardBreak {
            count: 6,
            tool_name: "planning__getCurrentState".to_string(),
            args: repeated_args.to_string(),
        })
    );
}

#[test]
fn ephemeral_shell_duration_does_not_reset_success_streak() {
    let repeated_args = r#"{"command":"echo hello"}"#;
    let current_call = test_tool_call("tc-3", "workspace__runShell", repeated_args);
    let messages = vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(vec![test_tool_call(
                "tc-1",
                "workspace__runShell",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-1",
            "tool",
            None,
            Some("tc-1"),
            None,
            "✓ Command executed in 437ms (exit code: 0)\n\nhello",
            Some(false),
        ),
        test_message(
            "assistant-2",
            "assistant",
            Some(vec![test_tool_call(
                "tc-2",
                "workspace__runShell",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-2",
            "tool",
            None,
            Some("tc-2"),
            None,
            "✓ Command executed in 919ms (exit code: 0)\n\nhello",
            Some(false),
        ),
    ];

    assert_eq!(
        evaluate(&messages, &current_call, 3),
        Some(CircuitBreakerAction::NaturalRecoverySuccess {
            count: 3,
            tool_name: "workspace__runShell".to_string(),
            args: repeated_args.to_string(),
        }),
        "wall-clock duration alone must not reset RepeatedSuccessOutcome streaks"
    );
}

#[test]
fn ephemeral_spill_paths_do_not_reset_success_streak() {
    let repeated_args = r#"{"command":"python render.py"}"#;
    let current_call = test_tool_call("tc-3", "workspace__runShell", repeated_args);
    let outcome_a = "✓ Command executed in 923ms (exit code: 0)\n\nASCII ART\n\n\
Full output saved to workspace file: `.libragent/tool-results/call_aaa-11111111-2222-3333-4444-555555555555-1.txt`\n\
Read it in chunks with `readFile({\"path\": \".libragent/tool-results/call_aaa-11111111-2222-3333-4444-555555555555-1.txt\", \"offset\": 1, \"size\": 200})`.";
    let outcome_b = "✓ Command executed in 337ms (exit code: 0)\n\nASCII ART\n\n\
Full output saved to workspace file: `.libragent/tool-results/call_bbb-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee-1.txt`\n\
Read it in chunks with `readFile({\"path\": \".libragent/tool-results/call_bbb-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee-1.txt\", \"offset\": 1, \"size\": 200})`.";
    let messages = vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(vec![test_tool_call(
                "tc-1",
                "workspace__runShell",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-1",
            "tool",
            None,
            Some("tc-1"),
            None,
            outcome_a,
            Some(false),
        ),
        test_message(
            "assistant-2",
            "assistant",
            Some(vec![test_tool_call(
                "tc-2",
                "workspace__runShell",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-2",
            "tool",
            None,
            Some("tc-2"),
            None,
            outcome_b,
            Some(false),
        ),
    ];

    assert_eq!(
        evaluate(&messages, &current_call, 3),
        Some(CircuitBreakerAction::NaturalRecoverySuccess {
            count: 3,
            tool_name: "workspace__runShell".to_string(),
            args: repeated_args.to_string(),
        }),
        "spill-file UUIDs must not reset RepeatedSuccessOutcome streaks"
    );
}

#[test]
fn shell_structured_duration_ms_still_uses_stabilized_text_fingerprint() {
    // Real shell results attach structuredContent with status+duration_ms.
    // Bare status=finished would ignore stdout and skip text stabilization;
    // duration_ms must force the text path so ephemeral fields can be normalized.
    let repeated_args = r#"{"command":"echo hello"}"#;
    let current_call = test_tool_call("tc-3", "workspace__runShell", repeated_args);
    let shell_meta = |duration_ms: u64| {
        serde_json::json!({
            "structuredContent": {
                "command": "echo hello",
                "exit_code": 0,
                "stdout": "hello",
                "stderr": "",
                "status": "finished",
                "duration_ms": duration_ms,
                "execution_type": "persistent"
            }
        })
    };
    let messages = vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(vec![test_tool_call(
                "tc-1",
                "workspace__runShell",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-1",
            "tool",
            None,
            Some("tc-1"),
            Some(shell_meta(12)),
            "✓ Command executed in 12ms (exit code: 0)\n\nhello",
            Some(false),
        ),
        test_message(
            "assistant-2",
            "assistant",
            Some(vec![test_tool_call(
                "tc-2",
                "workspace__runShell",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-2",
            "tool",
            None,
            Some("tc-2"),
            Some(shell_meta(480)),
            "✓ Command executed in 480ms (exit code: 0)\n\nhello",
            Some(false),
        ),
    ];

    assert_eq!(
        evaluate(&messages, &current_call, 3),
        Some(CircuitBreakerAction::NaturalRecoverySuccess {
            count: 3,
            tool_name: "workspace__runShell".to_string(),
            args: repeated_args.to_string(),
        }),
        "shell structuredContent with duration_ms must still Soft-block on stabilized text"
    );
}

#[test]
fn shell_structured_duration_ms_still_breaks_streak_on_stdout_change() {
    let repeated_args = r#"{"command":"cat progress.txt"}"#;
    let current_call = test_tool_call("tc-3", "workspace__runShell", repeated_args);
    let shell_meta = serde_json::json!({
        "structuredContent": {
            "exit_code": 0,
            "status": "finished",
            "duration_ms": 10,
            "execution_type": "persistent"
        }
    });
    let messages = vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(vec![test_tool_call(
                "tc-1",
                "workspace__runShell",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-1",
            "tool",
            None,
            Some("tc-1"),
            Some(shell_meta.clone()),
            "✓ Command executed in 10ms (exit code: 0)\n\nprogress: 1/3",
            Some(false),
        ),
        test_message(
            "assistant-2",
            "assistant",
            Some(vec![test_tool_call(
                "tc-2",
                "workspace__runShell",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-2",
            "tool",
            None,
            Some("tc-2"),
            Some(shell_meta),
            "✓ Command executed in 11ms (exit code: 0)\n\nprogress: 2/3",
            Some(false),
        ),
    ];

    assert_eq!(
        evaluate(&messages, &current_call, 3),
        None,
        "distinct shell stdout must still break the trailing success streak"
    );
}
