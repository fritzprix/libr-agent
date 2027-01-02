//! Resample-budget tests (#3679): budget exhaustion promoting to a hard
//! break and history-count blocking. Extracted from the
//! `tool_loop_resample_tests` root unchanged.

use super::fixtures::{
    build_active_session, ensure_active_sessions, resume_circuit_break_text, run_preprocess,
    test_message, test_tool_call, TEST_GUARD,
};
use tauri_mcp_agent_lib::agent::llm::preprocess_assistant_tool_calls_for_testing;
use tauri_mcp_agent_lib::agent::types::ToolCall;

#[tokio::test]
async fn default_resample_budget_exhaustion_promotes_to_hard_break() {
    let _guard = TEST_GUARD.lock().await;

    let session_id = "tool-loop-resample-hard-break-session";
    let repeated_args = r#"{"path":"src/main.ts"}"#;
    let repeated_error = "Error: file not found";

    let history_with_4 = vec![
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
        test_message(
            "assistant-3",
            "assistant",
            Some(vec![test_tool_call(
                "tc-3",
                "workspace__readFile",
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
            Some(serde_json::json!({ "toolError": true })),
            repeated_error,
            Some(true),
        ),
        test_message(
            "assistant-4",
            "assistant",
            Some(vec![test_tool_call(
                "tc-4",
                "workspace__readFile",
                repeated_args,
            )]),
            None,
            None,
            "",
            None,
        ),
        test_message(
            "tool-4",
            "tool",
            None,
            Some("tc-4"),
            Some(serde_json::json!({ "toolError": true })),
            repeated_error,
            Some(true),
        ),
    ];

    let active_sessions = ensure_active_sessions();
    let (preprocess_result, assistant_message) = run_preprocess(
        &active_sessions,
        session_id,
        history_with_4,
        vec![test_tool_call("tc-5", "workspace__readFile", repeated_args)],
    )
    .await;

    assert!(
        preprocess_result.forced_stop.is_some(),
        "expected hard break once resample budget is exhausted"
    );
    assert!(preprocess_result.tool_loop_resample.is_none());
    // #2957 G1.2 (contrast): the identical-call loop break carries no kind.
    // The real injected call's arguments, fed through the resume tool, must
    // keep the identical-parameters loop text.
    let break_call = assistant_message
        .tool_calls
        .as_ref()
        .and_then(|calls: &Vec<ToolCall>| calls.first())
        .expect("hard break injects a ui__circuitBreak call");
    assert_eq!(break_call.function.name, "ui__circuitBreak");
    let args: serde_json::Value = serde_json::from_str(&break_call.function.arguments)
        .expect("break arguments are valid JSON");
    assert!(
        args.get("kind").is_none() || args["kind"] == serde_json::json!(""),
        "the loop break must not claim the invalidToolArgs kind: {args}"
    );
    let resume_text = resume_circuit_break_text(&args);
    assert!(
        resume_text.contains("times with the same parameters"),
        "a loop break keeps the loop text: {resume_text}"
    );
    assert!(
        !resume_text.contains("cut off or not valid JSON"),
        "the invalid-args guidance must not appear for a loop break: {resume_text}"
    );
}

#[tokio::test]
async fn session_resample_budget_blocks_resample_when_history_count_stays_at_threshold() {
    let _guard = TEST_GUARD.lock().await;

    let session_id = "tool-loop-resample-session-budget-session";
    let repeated_args = r#"{"processId":"abc","timeout":0}"#;
    let repeated_status = "Process abc: running";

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
            repeated_status,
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
            repeated_status,
            Some(false),
        ),
    ];

    let budget_key = format!(
        "workspace__waitForProcess:{}",
        tauri_mcp_agent_lib::agent::llm::circuit_breaker::normalize_tool_arguments(repeated_args)
    );

    let active_sessions = ensure_active_sessions();
    {
        let mut sessions = active_sessions.write().await;
        let session = build_active_session(session_id, history.clone());
        session
            .tool_loop_resample_attempts
            .write()
            .await
            .insert(budget_key, 2);
        sessions.insert(session_id.to_string(), session);
    }

    let mut assistant_message = test_message(
        "assistant-current",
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
    );

    let preprocess_result = preprocess_assistant_tool_calls_for_testing(
        &active_sessions,
        session_id,
        &mut assistant_message,
    )
    .await;

    assert!(
        preprocess_result.tool_loop_resample.is_none(),
        "session resample budget must block resample even when history count stays at threshold"
    );
    assert!(
        !preprocess_result.loop_prevention_short_circuits.is_empty(),
        "expected loop-prevention short-circuit once resample budget is exhausted"
    );
}
