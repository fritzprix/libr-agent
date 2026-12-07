//! Post-tool hook envelopes: `PostToolUse`, `PostToolUseFailure`, and
//! `PermissionDenied` (#2925, #3004, #3075).

use crate::commands::agent_commands::ToolExecutionResult;
use tokio_util::sync::CancellationToken;

pub(super) async fn dispatch_post_tool_use_hook(
    session_id: &str,
    tool_name: &str,
    post_tool_input: serde_json::Value,
    post_tool_envelope: Option<serde_json::Value>,
    cancellation_token: &CancellationToken,
) -> Option<String> {
    // PostToolUse hook (#2925): runs after a successful tool call. Adds
    // `additionalContext` and `decision: "block"` feedback to the next LLM request.
    let mut post_tool_params = crate::services::hooks::HookEnvelopeParams::new(
        session_id,
        std::path::PathBuf::from("."),
        crate::services::hooks::HookEvent::PostToolUse,
    );
    post_tool_params.tool_name = Some(tool_name.to_string());
    post_tool_params.tool_input = Some(post_tool_input);
    post_tool_params.tool_response = post_tool_envelope;
    let post_tool_outcome = crate::services::hooks::dispatch_hook_event(
        crate::services::hooks::HookEvent::PostToolUse,
        tool_name,
        &post_tool_params,
        session_id,
    )
    .await;
    if post_tool_outcome.stops_processing {
        let stop_reason = post_tool_outcome.stop_message("PostToolUse hook stopped processing.");
        cancellation_token.cancel();
        return Some(stop_reason);
    }
    if let Some(ctx) = post_tool_outcome.joined_additional_context() {
        crate::services::hooks::push_turn_hook_context(session_id, &ctx);
    }
    if let Some(reason) = post_tool_feedback(&post_tool_outcome, tool_name) {
        crate::services::hooks::push_turn_hook_context(
            session_id,
            &format!("[PostToolUse hook block]: {reason}"),
        );
    }
    None
}

pub(super) async fn dispatch_post_tool_use_failure_hook(
    session_id: &str,
    tool_name: &str,
    post_tool_input: serde_json::Value,
    result: &ToolExecutionResult,
    cancellation_token: &CancellationToken,
) -> Option<String> {
    let mut params = crate::services::hooks::HookEnvelopeParams::new(
        session_id,
        std::path::PathBuf::from("."),
        crate::services::hooks::HookEvent::PostToolUseFailure,
    );
    params.tool_name = Some(tool_name.to_string());
    params.tool_input = Some(post_tool_input);
    params.tool_error = result
        .error
        .clone()
        .or_else(|| (!result.content.is_empty()).then(|| result.content.clone()));
    params.is_interrupt = Some(result.cancellation.is_some());
    params.tool_response = Some(post_tool_response(result));
    let outcome = crate::services::hooks::dispatch_hook_event(
        crate::services::hooks::HookEvent::PostToolUseFailure,
        tool_name,
        &params,
        session_id,
    )
    .await;
    if outcome.stops_processing {
        let stop_reason = outcome.stop_message("PostToolUseFailure hook stopped processing.");
        cancellation_token.cancel();
        return Some(stop_reason);
    }
    if let Some(ctx) = outcome.joined_additional_context() {
        crate::services::hooks::push_turn_hook_context(session_id, &ctx);
    }
    None
}

/// The `PermissionDenied` envelope: the call that was denied and the reason
/// in words (#3075 G2.1).
pub(super) fn permission_denied_params(
    session_id: &str,
    tool_name: &str,
    tool_input: &serde_json::Value,
    reason: &str,
) -> crate::services::hooks::HookEnvelopeParams {
    let mut params = crate::services::hooks::HookEnvelopeParams::new(
        session_id,
        std::path::PathBuf::from("."),
        crate::services::hooks::HookEvent::PermissionDenied,
    );
    params.tool_name = Some(tool_name.to_string());
    params.tool_input = Some(tool_input.clone());
    params.denial_reason = Some(reason.to_string());
    params
}

pub(super) async fn dispatch_permission_denied_hook(
    session_id: &str,
    tool_name: &str,
    tool_input: &serde_json::Value,
    reason: &str,
) {
    let params = permission_denied_params(session_id, tool_name, tool_input, reason);
    let outcome = crate::services::hooks::dispatch_hook_event(
        crate::services::hooks::HookEvent::PermissionDenied,
        tool_name,
        &params,
        session_id,
    )
    .await;
    if let Some(ctx) = outcome.joined_additional_context() {
        crate::services::hooks::push_turn_hook_context(session_id, &ctx);
    }
}

/// Feedback a `PostToolUse` hook wants the agent to see before the next request
/// (#3004): a `block` decision surfaces its `reason`. (`continue: false` is
/// handled before `continue_after_tool` so the turn ends immediately.)
fn post_tool_feedback(
    outcome: &crate::services::hooks::HookDispatchResult,
    tool_name: &str,
) -> Option<String> {
    if outcome.decision == Some(crate::services::hooks::HookDecision::Block) {
        return Some(
            outcome
                .reason
                .clone()
                .filter(|r| !r.trim().is_empty())
                .unwrap_or_else(|| {
                    format!("PostToolUse hook blocked continuation after '{tool_name}'.")
                }),
        );
    }
    None
}

/// Envelope `tool_response` for a `PostToolUse` hook (#3004).
///
/// The hook sees the real tool result, not a `{ "is_error": false }` stub, in the
/// same shape the MCP layer produced.
pub(super) fn post_tool_response(result: &ToolExecutionResult) -> serde_json::Value {
    serde_json::json!({
        "success": result.success,
        "is_error": result.is_error,
        "content": result.content,
        "structured_content": result.structured_content,
        "error": result.error,
    })
}

#[cfg(test)]
mod tests {
    use super::{permission_denied_params, post_tool_feedback, post_tool_response};
    use crate::commands::agent_commands::ToolExecutionResult;
    use crate::services::hooks::{HookDecision, HookDispatchResult};

    fn empty_result() -> HookDispatchResult {
        HookDispatchResult {
            additional_context: vec![],
            decision: None,
            reason: None,
            updated_input: None,
            stop_reason: None,
            stops_processing: false,
            display_content: None,
        }
    }

    #[test]
    fn post_tool_feedback_reports_block_only() {
        assert_eq!(
            post_tool_feedback(&empty_result(), "workspace__readFile"),
            None
        );

        let blocked = HookDispatchResult {
            decision: Some(HookDecision::Block),
            reason: Some("read the docs first".to_string()),
            ..empty_result()
        };
        assert_eq!(
            post_tool_feedback(&blocked, "workspace__readFile").as_deref(),
            Some("read the docs first")
        );
    }

    #[test]
    fn tool_response_carries_the_real_result() {
        let tool_result = ToolExecutionResult {
            success: true,
            content: "line 42: needle".to_string(),
            mcp_content: None,
            structured_content: Some(serde_json::json!({ "matches": 1 })),
            error: None,
            is_error: false,
            cancellation: None,
            execution_duration_ms: Some(7),
        };
        let response = post_tool_response(&tool_result);
        assert_eq!(response["is_error"], serde_json::json!(false));
        assert_eq!(response["content"], serde_json::json!("line 42: needle"));
        assert_eq!(
            response["structured_content"]["matches"],
            serde_json::json!(1)
        );
        assert_ne!(response, serde_json::json!({ "is_error": false }));
    }

    #[test]
    fn permission_denied_envelope_carries_the_denied_call_and_message() {
        let denied = serde_json::json!({"command": "rm -rf /"});
        let params = permission_denied_params(
            "sess-denied",
            "workspace__runShell",
            &denied,
            "Blocked workspace__runShell because it matches a hard shell safety rule",
        );

        assert_eq!(
            params.event,
            crate::services::hooks::HookEvent::PermissionDenied
        );
        assert_eq!(params.tool_name.as_deref(), Some("workspace__runShell"));
        assert_eq!(
            params.tool_input.as_ref(),
            Some(&denied),
            "the payload must carry the call that was denied"
        );
        assert_eq!(
            params.denial_reason.as_deref(),
            Some("Blocked workspace__runShell because it matches a hard shell safety rule"),
            "the payload must carry the refusal in words, not a guard label"
        );
    }
}
