// Mixed-batch and intra-batch duplicate tests.
//
// Test bodies moved verbatim from the former monolith (#3444).
use super::harness::*;

fn mixed_batch_history() -> Vec<Message> {
    vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(mixed_batch(["tc-1a", "tc-1b", "tc-1c"], "")),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-1a",
            "tool",
            None,
            Some("tc-1a"),
            None,
            "ok a",
            Some(false),
        ),
        test_message(
            "tool-1b",
            "tool",
            None,
            Some("tc-1b"),
            None,
            "ok b",
            Some(false),
        ),
        test_message(
            "tool-1c",
            "tool",
            None,
            Some("tc-1c"),
            None,
            "ok c",
            Some(false),
        ),
        test_message(
            "assistant-2",
            "assistant",
            Some(mixed_batch(["tc-2a", "tc-2b", "tc-2c"], "")),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-2a",
            "tool",
            None,
            Some("tc-2a"),
            None,
            "ok a",
            Some(false),
        ),
        test_message(
            "tool-2b",
            "tool",
            None,
            Some("tc-2b"),
            None,
            "ok b",
            Some(false),
        ),
        test_message(
            "tool-2c",
            "tool",
            None,
            Some("tc-2c"),
            None,
            "ok c",
            Some(false),
        ),
    ]
}

fn mixed_batch_history_three_turns() -> Vec<Message> {
    let mut history = mixed_batch_history();
    history.extend([
        test_message(
            "assistant-3",
            "assistant",
            Some(mixed_batch(["tc-3a", "tc-3b", "tc-3c"], "")),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-3a",
            "tool",
            None,
            Some("tc-3a"),
            None,
            "ok a",
            Some(false),
        ),
        test_message(
            "tool-3b",
            "tool",
            None,
            Some("tc-3b"),
            None,
            "ok b",
            Some(false),
        ),
        test_message(
            "tool-3c",
            "tool",
            None,
            Some("tc-3c"),
            None,
            "ok c",
            Some(false),
        ),
    ]);
    history
}

#[test]
fn mixed_batch_escalates_before_hard_break_when_offset_allows_gap() {
    let messages = mixed_batch_history_three_turns();
    let current = mixed_batch(["tc-4a", "tc-4b", "tc-4c"], "");

    assert_eq!(
        evaluate_batch_circuit_breaker(
            &messages,
            &current,
            3,
            2,
            &WaitPreventionSettings::default(),
        ),
        Some(CircuitBreakerAction::RepeatedBatchSequenceEscalate {
            count: 4,
            tool_name: "workspace__readFile".to_string(),
            args: r#"{"path":"a.ts"}"#.to_string(),
        })
    );
}

#[test]
fn mixed_batch_repetition_is_detected_across_turns() {
    let messages = mixed_batch_history();
    let current = mixed_batch(["tc-3a", "tc-3b", "tc-3c"], "");

    assert_eq!(
        evaluate_batch_circuit_breaker(
            &messages,
            &current,
            3,
            1,
            &WaitPreventionSettings::default(),
        ),
        Some(CircuitBreakerAction::RepeatedBatchSequence {
            count: 3,
            tool_name: "workspace__readFile".to_string(),
            args: r#"{"path":"a.ts"}"#.to_string(),
        })
    );
}

#[test]
fn mixed_batch_different_outcomes_do_not_accumulate_toward_threshold() {
    // Same batch fingerprint with progressing tool results only counts the
    // trailing identical-outcome segment.
    let messages = vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(mixed_batch(["tc-1a", "tc-1b", "tc-1c"], "")),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-1a",
            "tool",
            None,
            Some("tc-1a"),
            None,
            "running a",
            Some(false),
        ),
        test_message(
            "tool-1b",
            "tool",
            None,
            Some("tc-1b"),
            None,
            "running b",
            Some(false),
        ),
        test_message(
            "tool-1c",
            "tool",
            None,
            Some("tc-1c"),
            None,
            "running c",
            Some(false),
        ),
        test_message(
            "assistant-2",
            "assistant",
            Some(mixed_batch(["tc-2a", "tc-2b", "tc-2c"], "")),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-2a",
            "tool",
            None,
            Some("tc-2a"),
            None,
            "done a",
            Some(false),
        ),
        test_message(
            "tool-2b",
            "tool",
            None,
            Some("tc-2b"),
            None,
            "done b",
            Some(false),
        ),
        test_message(
            "tool-2c",
            "tool",
            None,
            Some("tc-2c"),
            None,
            "done c",
            Some(false),
        ),
    ];
    let current = mixed_batch(["tc-3a", "tc-3b", "tc-3c"], "");

    assert_eq!(
        evaluate_batch_circuit_breaker(
            &messages,
            &current,
            3,
            1,
            &WaitPreventionSettings::default(),
        ),
        None,
        "changing batch outcomes must not Soft-block the next identical batch"
    );
}

#[test]
fn mixed_batch_hard_breaks_after_threshold_plus_offset() {
    let mut messages = mixed_batch_history();
    messages.push(test_message(
        "assistant-3",
        "assistant",
        Some(mixed_batch(["tc-3a", "tc-3b", "tc-3c"], "")),
        None,
        None,
        "",
        None,
    ));
    messages.push(test_message(
        "tool-3a",
        "tool",
        None,
        Some("tc-3a"),
        None,
        "ok",
        Some(false),
    ));
    let current = mixed_batch(["tc-4a", "tc-4b", "tc-4c"], "");

    assert_eq!(
        evaluate_batch_circuit_breaker(
            &messages,
            &current,
            3,
            1,
            &WaitPreventionSettings::default(),
        ),
        Some(CircuitBreakerAction::HardBreak {
            count: 4,
            tool_name: "workspace__readFile".to_string(),
            args: r#"{"path":"a.ts"}"#.to_string(),
        })
    );
}

#[test]
fn user_message_resets_batch_streak() {
    let mut messages = mixed_batch_history();
    messages.push(test_message(
        "user-1",
        "user",
        None,
        None,
        None,
        "please continue",
        None,
    ));
    messages.push(test_message(
        "assistant-3",
        "assistant",
        Some(mixed_batch(["tc-3a", "tc-3b", "tc-3c"], "")),
        None,
        None,
        "",
        None,
    ));
    messages.push(test_message(
        "tool-3a",
        "tool",
        None,
        Some("tc-3a"),
        None,
        "ok",
        Some(false),
    ));

    let current = mixed_batch(["tc-4a", "tc-4b", "tc-4c"], "");
    // After a user turn, only one prior matching batch remains consecutive.
    assert_eq!(
        evaluate_batch_circuit_breaker(
            &messages,
            &current,
            3,
            1,
            &WaitPreventionSettings::default(),
        ),
        None
    );
}

#[test]
fn intra_batch_duplicate_signatures_are_detected() {
    let tool_calls = vec![
        test_tool_call("tc-1", "workspace__readFile", r#"{"path":"a.ts"}"#),
        test_tool_call("tc-2", "workspace__listDirectory", r#"{"path":"."}"#),
        test_tool_call("tc-3", "workspace__readFile", r#"{"path":"a.ts"}"#),
    ];

    let duplicates = find_intra_batch_duplicates(&tool_calls);
    assert!(!duplicates.contains_key("tc-1"));
    assert!(!duplicates.contains_key("tc-2"));
    assert_eq!(
        duplicates.get("tc-3"),
        Some(&CircuitBreakerAction::DuplicateInBatch {
            tool_name: "workspace__readFile".to_string(),
            args: r#"{"path":"a.ts"}"#.to_string(),
            duplicate_of_tool_call_id: "tc-1".to_string(),
        })
    );
}

#[test]
fn intra_batch_duplicate_ignores_json_key_order() {
    let tool_calls = vec![
        test_tool_call(
            "tc-1",
            "workspace__readFile",
            r#"{"path":"a.ts","offset":1}"#,
        ),
        test_tool_call(
            "tc-2",
            "workspace__readFile",
            r#"{"offset":1,"path":"a.ts"}"#,
        ),
    ];

    let duplicates = find_intra_batch_duplicates(&tool_calls);
    assert_eq!(
        duplicates.get("tc-2"),
        Some(&CircuitBreakerAction::DuplicateInBatch {
            tool_name: "workspace__readFile".to_string(),
            args: r#"{"offset":1,"path":"a.ts"}"#.to_string(),
            duplicate_of_tool_call_id: "tc-1".to_string(),
        })
    );
}

#[test]
fn intra_batch_three_identical_calls_all_point_to_first() {
    let args = r#"{"description":"same todo"}"#;
    let tool_calls = vec![
        test_tool_call("tc-1", "planning__addTodo", args),
        test_tool_call("tc-2", "planning__addTodo", args),
        test_tool_call("tc-3", "planning__addTodo", args),
    ];

    let duplicates = find_intra_batch_duplicates(&tool_calls);
    assert!(!duplicates.contains_key("tc-1"));
    assert_eq!(
        duplicates.get("tc-2"),
        Some(&CircuitBreakerAction::DuplicateInBatch {
            tool_name: "planning__addTodo".to_string(),
            args: args.to_string(),
            duplicate_of_tool_call_id: "tc-1".to_string(),
        })
    );
    assert_eq!(
        duplicates.get("tc-3"),
        Some(&CircuitBreakerAction::DuplicateInBatch {
            tool_name: "planning__addTodo".to_string(),
            args: args.to_string(),
            duplicate_of_tool_call_id: "tc-1".to_string(),
        }),
        "third identical call must cite the first occurrence, not the second"
    );
}

#[test]
fn duplicate_in_batch_guidance_cites_origin_and_truncates_long_args() {
    let with_id = build_loop_prevention_guidance(&LoopPreventionShortCircuit {
        kind: LoopPreventionKind::DuplicateInBatch,
        tool_name: "planning__addTodo".to_string(),
        args: r#"{"description":"IMF PPP 추정"}"#.to_string(),
        count: 2,
        duplicate_of_tool_call_id: Some("earlier-call-id".to_string()),
    });
    assert!(with_id.contains("earlier tool_call_id 'earlier-call-id'"));
    assert!(with_id.contains("IMF PPP 추정"));
    assert!(with_id.contains("different arguments are not blocked"));

    let without_id = build_loop_prevention_guidance(&LoopPreventionShortCircuit {
        kind: LoopPreventionKind::DuplicateInBatch,
        tool_name: "planning__addTodo".to_string(),
        args: r#"{"description":"x"}"#.to_string(),
        count: 2,
        duplicate_of_tool_call_id: None,
    });
    assert!(without_id.contains("duplicate of an earlier call"));
    assert!(!without_id.contains("tool_call_id 'an earlier call'"));

    let long_args: String = format!("{{\"description\":\"{}\"}}", "한".repeat(200));
    let truncated = build_loop_prevention_guidance(&LoopPreventionShortCircuit {
        kind: LoopPreventionKind::DuplicateInBatch,
        tool_name: "planning__addTodo".to_string(),
        args: long_args,
        count: 2,
        duplicate_of_tool_call_id: Some("tc-1".to_string()),
    });
    let matched_line = truncated
        .lines()
        .find(|line| line.starts_with("Matched arguments:"))
        .expect("matched arguments line");
    assert!(
        matched_line.ends_with('…'),
        "long args preview must truncate with ellipsis: {matched_line}"
    );
}

#[tokio::test]
async fn preprocess_short_circuits_whole_repeated_batch() {
    let session_id = "batch-loop-preprocess-session";
    let history = mixed_batch_history();
    let active_sessions = ensure_active_sessions();
    {
        let mut sessions = active_sessions.write().await;
        sessions.insert(
            session_id.to_string(),
            build_active_session(session_id, history),
        );
    }

    let current = mixed_batch(["tc-3a", "tc-3b", "tc-3c"], "");
    let mut assistant_message = test_message(
        "assistant-3",
        "assistant",
        Some(current.clone()),
        None,
        None,
        "",
        None,
    );

    let preprocess_result = preprocess_assistant_tool_calls_for_testing(
        &active_sessions,
        session_id,
        &mut assistant_message,
    )
    .await;

    assert!(preprocess_result.forced_stop.is_none());
    assert_eq!(preprocess_result.loop_prevention_short_circuits.len(), 3);
    for tool_call in &current {
        let short_circuit = preprocess_result
            .loop_prevention_short_circuits
            .get(&tool_call.id)
            .expect("each identical-batch call is short-circuited");
        assert_eq!(
            short_circuit.kind,
            LoopPreventionKind::RepeatedBatchSequence
        );
        assert_eq!(short_circuit.count, 3);
    }

    // Tool call list is preserved (execution layer applies short-circuits).
    assert_eq!(
        assistant_message
            .tool_calls
            .as_ref()
            .map(|calls| calls.len()),
        Some(3)
    );
}

#[test]
fn batch_fingerprint_hashes_when_over_size_cap() {
    // Build a batch whose joined signatures exceed MAX_BATCH_FINGERPRINT_BYTES.
    let huge_args = format!(r#"{{"blob":"{}"}}"#, "x".repeat(40_000));
    let tool_calls: Vec<_> = (0..3)
        .map(|i| test_tool_call(&format!("tc-{i}"), "workspace__readFile", &huge_args))
        .collect();

    let fingerprint = batch_fingerprint(&tool_calls);
    assert!(
        fingerprint.starts_with("hashed:"),
        "oversized fingerprints should collapse to a hash: {fingerprint}"
    );
    assert_eq!(
        batch_fingerprint(&tool_calls),
        fingerprint,
        "identical oversized batches must still fingerprint-equal"
    );
}

#[test]
fn normalize_tool_arguments_is_stable_for_nested_objects() {
    let left = r#"{"a":{"z":1,"y":2},"b":[3,4]}"#;
    let right = r#"{"b":[3,4],"a":{"y":2,"z":1}}"#;
    assert_eq!(
        normalize_tool_arguments(left),
        normalize_tool_arguments(right)
    );
}

#[test]
fn normalize_tool_arguments_is_stable_for_truncated_and_redacted_args() {
    let truncated_1 = r#"{"path":"foo.txt","content":"abcdef"#;
    let truncated_2 = r#"{"path":"foo.txt","content":"abcdefghijklmnop"#;
    assert_eq!(
        normalize_tool_arguments(truncated_1),
        TRUNCATED_OR_MALFORMED_ARGS_SIGNATURE
    );
    assert_eq!(
        normalize_tool_arguments(truncated_2),
        TRUNCATED_OR_MALFORMED_ARGS_SIGNATURE
    );
    assert_eq!(
        normalize_tool_arguments(truncated_1),
        normalize_tool_arguments(truncated_2)
    );

    let redacted_1 = "<redacted: 100 bytes, truncated>";
    let redacted_2 = "<redacted: 5000 bytes, truncated>";
    assert_eq!(
        normalize_tool_arguments(redacted_1),
        TRUNCATED_OR_MALFORMED_ARGS_SIGNATURE
    );
    assert_eq!(
        normalize_tool_arguments(redacted_2),
        TRUNCATED_OR_MALFORMED_ARGS_SIGNATURE
    );
    assert_eq!(
        normalize_tool_arguments(redacted_1),
        normalize_tool_arguments(redacted_2)
    );
}

#[tokio::test]
async fn preprocess_only_short_circuits_intra_batch_duplicates() {
    let session_id = "intra-batch-preprocess-session";
    let active_sessions = ensure_active_sessions();
    {
        let mut sessions = active_sessions.write().await;
        sessions.insert(
            session_id.to_string(),
            build_active_session(session_id, Vec::new()),
        );
    }

    let mut assistant_message = test_message(
        "assistant-1",
        "assistant",
        Some(vec![
            test_tool_call("tc-1", "workspace__readFile", r#"{"path":"a.ts"}"#),
            test_tool_call("tc-2", "workspace__listDirectory", r#"{"path":"."}"#),
            test_tool_call("tc-3", "workspace__readFile", r#"{"path":"a.ts"}"#),
        ]),
        None,
        None,
        "",
        None,
    );

    let preprocess_result = preprocess_assistant_tool_calls_for_testing(
        &active_sessions,
        session_id,
        &mut assistant_message,
    )
    .await;

    assert!(preprocess_result.forced_stop.is_none());
    assert!(
        !preprocess_result
            .loop_prevention_short_circuits
            .contains_key("tc-1"),
        "first unique signature must still execute"
    );
    assert!(
        !preprocess_result
            .loop_prevention_short_circuits
            .contains_key("tc-2"),
        "non-duplicate sibling must still execute"
    );
    let dup = preprocess_result
        .loop_prevention_short_circuits
        .get("tc-3")
        .expect("duplicate signature is short-circuited");
    assert_eq!(dup.kind, LoopPreventionKind::DuplicateInBatch);
    assert_eq!(
        dup.duplicate_of_tool_call_id.as_deref(),
        Some("tc-1"),
        "guidance must cite the earlier identical call in the batch"
    );
}
