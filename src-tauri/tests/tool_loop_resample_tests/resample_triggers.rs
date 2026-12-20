//! Resample-trigger tests (#3679): repeated error/success/batch outcomes and
//! duplicate-in-batch suppression. Extracted from the
//! `tool_loop_resample_tests` root unchanged.

use super::fixtures::{
    ensure_active_sessions, run_preprocess, test_message, test_tool_call, TEST_GUARD,
};
use tauri_mcp_agent_lib::agent::llm::natural_recovery::LoopPreventionKind;

#[tokio::test]
async fn repeated_error_outcome_triggers_resample_with_default_settings() {
    let _guard = TEST_GUARD.lock().await;

    let session_id = "tool-loop-resample-error-session";
    let repeated_args = r#"{"path":"src/main.ts"}"#;
    let repeated_error = "Error: file not found";

    let history = vec![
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
            Some(serde_json::json!({ "toolError": true })),
            repeated_error,
            Some(true),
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
            Some(serde_json::json!({ "toolError": true })),
            repeated_error,
            Some(true),
        ),
    ];

    let active_sessions = ensure_active_sessions();
    let (preprocess_result, _) = run_preprocess(
        &active_sessions,
        session_id,
        history,
        vec![test_tool_call("tc-3", "workspace__readFile", repeated_args)],
    )
    .await;

    assert!(preprocess_result.forced_stop.is_none());
    let decision = preprocess_result
        .tool_loop_resample
        .as_ref()
        .expect("expected tool_loop_resample decision");
    assert_eq!(decision.count, 3);
    assert_eq!(decision.attempt_index, 0);
    assert!(matches!(
        decision.kind,
        LoopPreventionKind::RepeatedErrorOutcome | LoopPreventionKind::RepeatedErrorEscalate
    ));
}

#[tokio::test]
async fn repeated_success_outcome_triggers_resample_decision() {
    let _guard = TEST_GUARD.lock().await;

    let session_id = "tool-loop-resample-success-session";
    let repeated_args = r#"{"processId":"abc","timeout":0}"#;
    let status = "Process abc: running";

    let history = vec![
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

    let active_sessions = ensure_active_sessions();
    let (preprocess_result, _) = run_preprocess(
        &active_sessions,
        session_id,
        history,
        vec![test_tool_call(
            "tc-3",
            "workspace__waitForProcess",
            repeated_args,
        )],
    )
    .await;

    let decision = preprocess_result
        .tool_loop_resample
        .as_ref()
        .expect("expected resample for repeated success outcome");
    assert_eq!(decision.count, 3);
    assert!(matches!(
        decision.kind,
        LoopPreventionKind::RepeatedSuccessOutcome
    ));
}

#[tokio::test]
async fn repeated_batch_sequence_triggers_resample_decision() {
    let _guard = TEST_GUARD.lock().await;

    let session_id = "tool-loop-resample-batch-session";
    let read_args = r#"{"path":"a.ts"}"#;
    let list_args = r#"{"path":"."}"#;
    let search_args = r#"{"query":"foo"}"#;

    let batch = |ids: [&str; 3]| {
        vec![
            test_tool_call(ids[0], "workspace__readFile", read_args),
            test_tool_call(ids[1], "workspace__listDirectory", list_args),
            test_tool_call(ids[2], "knowledge__search", search_args),
        ]
    };

    let history = vec![
        test_message(
            "assistant-1",
            "assistant",
            Some(batch(["tc-1a", "tc-1b", "tc-1c"])),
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
            Some(batch(["tc-2a", "tc-2b", "tc-2c"])),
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
    ];

    let active_sessions = ensure_active_sessions();
    let (preprocess_result, _) = run_preprocess(
        &active_sessions,
        session_id,
        history,
        batch(["tc-3a", "tc-3b", "tc-3c"]),
    )
    .await;

    let decision = preprocess_result
        .tool_loop_resample
        .as_ref()
        .expect("expected resample for repeated batch sequence");
    assert_eq!(decision.count, 3);
    assert!(matches!(
        decision.kind,
        LoopPreventionKind::RepeatedBatchSequence
    ));
}

#[tokio::test]
async fn duplicate_in_batch_does_not_trigger_resample() {
    let _guard = TEST_GUARD.lock().await;

    let session_id = "tool-loop-resample-duplicate-session";
    let read_args = r#"{"path":"a.ts"}"#;

    let active_sessions = ensure_active_sessions();
    let (preprocess_result, _) = run_preprocess(
        &active_sessions,
        session_id,
        Vec::new(),
        vec![
            test_tool_call("tc-1", "workspace__readFile", read_args),
            test_tool_call("tc-2", "workspace__listDirectory", r#"{"path":"."}"#),
            test_tool_call("tc-3", "workspace__readFile", read_args),
        ],
    )
    .await;

    assert!(
        preprocess_result.tool_loop_resample.is_none(),
        "duplicate in batch uses legacy short-circuit only"
    );
    let dup = preprocess_result
        .loop_prevention_short_circuits
        .get("tc-3")
        .expect("duplicate call short-circuited");
    assert_eq!(dup.kind, LoopPreventionKind::DuplicateInBatch);
}
