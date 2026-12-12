// Outcome-streak basics tests.
//
// Test bodies moved verbatim from the former monolith (#3444).
use super::harness::*;

#[test]
fn different_success_outcomes_do_not_accumulate_toward_threshold() {
    let repeated_args = r#"{"path":"src/main.ts"}"#;
    let current_call = test_tool_call("tc-3", "workspace__readFile", repeated_args);
    let messages = vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(vec![test_tool_call(
                "tc-1",
                "workspace__readFile",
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
            "src/main.ts contents v1",
            Some(false),
        ),
        test_message(
            "assistant-2",
            "assistant",
            Some(vec![test_tool_call(
                "tc-2",
                "workspace__readFile",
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
            "src/main.ts contents v2",
            Some(false),
        ),
    ];

    assert_eq!(
        evaluate(&messages, &current_call, 3),
        None,
        "changing outcomes must not Soft-block the next identical call"
    );
}

#[test]
fn identical_success_outcomes_still_trigger_natural_recovery() {
    let repeated_args = r#"{"processId":"abc","timeout":0}"#;
    let status = "Process abc: running";
    let current_call = test_tool_call("tc-3", "workspace__waitForProcess", repeated_args);
    let messages = vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(vec![test_tool_call(
                "tc-1",
                "workspace__waitForProcess",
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
                "workspace__waitForProcess",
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
        evaluate(&messages, &current_call, 3),
        Some(CircuitBreakerAction::NaturalRecoverySuccess {
            count: 3,
            tool_name: "workspace__waitForProcess".to_string(),
            args: repeated_args.to_string(),
        })
    );
}

#[test]
fn polling_outcome_progress_resets_trailing_streak() {
    let repeated_args = r#"{"processId":"abc","timeout":0}"#;
    let current_call = test_tool_call("tc-4", "workspace__waitForProcess", repeated_args);
    let messages = vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(vec![test_tool_call(
                "tc-1",
                "workspace__waitForProcess",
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
            "Process abc: running",
            Some(false),
        ),
        test_message(
            "assistant-2",
            "assistant",
            Some(vec![test_tool_call(
                "tc-2",
                "workspace__waitForProcess",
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
            "Process abc: running",
            Some(false),
        ),
        test_message(
            "assistant-3",
            "assistant",
            Some(vec![test_tool_call(
                "tc-3",
                "workspace__waitForProcess",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-3",
            "tool",
            None,
            Some("tc-3"),
            None,
            "Process abc: completed",
            Some(false),
        ),
    ];

    assert_eq!(
        evaluate(&messages, &current_call, 3),
        None,
        "after outcome changes to completed, next identical call must not Soft-block"
    );
}

#[test]
fn structured_loop_fingerprint_drives_outcome_signature() {
    let repeated_args = r#"{"sessionId":"abc","wait":false}"#;
    let current_call = test_tool_call("tc-3", "agent__checkSession", repeated_args);
    let structured = |status: &str, turn: u64| {
        Some(serde_json::json!({
            "structuredContent": {
                "loopFingerprint": format!("{status}:{turn}"),
                "status": status,
                "turnCount": turn,
            }
        }))
    };

    let messages = vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(vec![test_tool_call(
                "tc-1",
                "agent__checkSession",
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
            structured("busy", 1),
            "ignored text body",
            Some(false),
        ),
        test_message(
            "assistant-2",
            "assistant",
            Some(vec![test_tool_call(
                "tc-2",
                "agent__checkSession",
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
            structured("busy", 2),
            "ignored text body",
            Some(false),
        ),
    ];

    assert_eq!(
        evaluate(&messages, &current_call, 3),
        None,
        "changing structured loopFingerprint must reset the trailing streak"
    );

    let messages_identical = vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(vec![test_tool_call(
                "tc-1",
                "agent__checkSession",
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
            structured("busy", 1),
            "ignored text body",
            Some(false),
        ),
        test_message(
            "assistant-2",
            "assistant",
            Some(vec![test_tool_call(
                "tc-2",
                "agent__checkSession",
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
            structured("busy", 1),
            "ignored text body",
            Some(false),
        ),
    ];

    assert!(
        matches!(
            evaluate(&messages_identical, &current_call, 3),
            Some(CircuitBreakerAction::NaturalRecoverySuccess { .. })
        ),
        "identical structured loopFingerprint must accumulate toward threshold"
    );
}

#[test]
fn success_track_guidance_recommends_blocking_wait() {
    let guidance = build_loop_prevention_guidance(&LoopPreventionShortCircuit {
        kind: LoopPreventionKind::RepeatedSuccessOutcome,
        tool_name: "workspace__waitForProcess".to_string(),
        args: "{}".to_string(),
        count: 3,
        duplicate_of_tool_call_id: None,
    });

    assert!(guidance.contains("blocked"));
    assert!(guidance.contains("blocking wait"));
    assert!(guidance.contains("wait=true"));
    assert!(!guidance.contains("sleep"));
}

#[test]
fn sanitize_circuit_breaker_log_tool_name_strips_controls() {
    let dirty = "planning__getCurrentState\n\u{0007}<script>";
    let clean = sanitize_circuit_breaker_log_tool_name(dirty);
    assert!(!clean.contains('\n'));
    assert!(!clean.contains('\u{0007}'));
    assert!(clean.contains("planning__getCurrentState"));
}
