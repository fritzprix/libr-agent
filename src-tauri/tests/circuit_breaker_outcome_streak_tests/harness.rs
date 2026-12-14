// Shared imports, the evaluate helper, and the wait-group constants/builders
// for the circuit_breaker_outcome_streak_tests parts (#3444).
pub use crate::circuit_breaker_fixtures::{test_message, test_tool_call};
pub use tauri_mcp_agent_lib::agent::llm::circuit_breaker::{
    build_tool_call_indices, evaluate_circuit_breaker_action,
    sanitize_circuit_breaker_log_tool_name, CircuitBreakerAction, WaitPreventionSettings,
};
pub use tauri_mcp_agent_lib::agent::llm::natural_recovery::{
    build_loop_prevention_guidance, LoopPreventionKind, LoopPreventionShortCircuit,
};
pub use tauri_mcp_agent_lib::agent::types::ToolCall;
pub use tauri_mcp_agent_lib::models::chat::Message;

pub fn evaluate(
    messages: &[Message],
    tool_call: &ToolCall,
    threshold: usize,
) -> Option<CircuitBreakerAction> {
    let call_signature_by_id = build_tool_call_indices(messages);
    evaluate_circuit_breaker_action(
        messages,
        tool_call,
        &call_signature_by_id,
        threshold,
        1,
        &WaitPreventionSettings::default(),
    )
}

// ---- Wait-aware loop prevention (#2610) ----
//
// Identical calls that each take >= the wait threshold are *waits* (e.g.
// `waitForProcess(timeout=10)`), not fast loops. They skip the fast ladder and
// follow guide_count/break_count from WaitPreventionSettings (default 10/10).

pub const WAIT_TOOL: &str = "workspace__waitForProcess";
pub const WAIT_ARGS: &str = r#"{"processId":"proc-1","timeout":10}"#;
pub const WAIT_OUTCOME: &str = "Process proc-1: running";
pub const SLOW_MS: u64 = 12_000;

pub fn wait_call(n: usize) -> ToolCall {
    test_tool_call(&format!("tc-current-{n}"), WAIT_TOOL, WAIT_ARGS)
}

/// `count` identical (call, outcome) pairs whose results each recorded `SLOW_MS`.
pub fn slow_wait_history(count: usize) -> Vec<Message> {
    let mut messages = Vec::new();
    for i in 0..count {
        let id = format!("tc-{i}");
        messages.push(test_message(
            &format!("assistant-{i}"),
            "assistant",
            Some(vec![test_tool_call(&id, WAIT_TOOL, WAIT_ARGS)]),
            None,
            None,
            "",
            None,
        ));
        messages.push(test_message(
            &format!("tool-{i}"),
            "tool",
            None,
            Some(&id),
            Some(serde_json::json!({ "executionDurationMs": SLOW_MS })),
            WAIT_OUTCOME,
            Some(false),
        ));
    }
    messages
}
