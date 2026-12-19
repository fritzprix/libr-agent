use tauri_mcp_agent_lib::agent::state::PendingApprovalKind;
use tauri_mcp_agent_lib::agent::tool_approvals::{
    approval_request_for_runtime, pending_approval_is_auto_approvable_in_yolo,
    requires_unconditional_approval, ToolApprovalRequest, ToolExecutionPolicyDecision,
    UNCONDITIONAL_APPROVAL_NEEDS_APPROVAL,
};
use tauri_mcp_agent_lib::services::AgentService;

fn policy_request(description: &str) -> ToolApprovalRequest {
    ToolApprovalRequest {
        description: description.to_string(),
        input_preview: "args".to_string(),
        masked_arguments: None,
        enforced_in_unsafe: false,
        timeout: None,
    }
}

#[test]
fn yolo_skips_normal_approval_but_keeps_hard_approval() {
    let normal = ToolExecutionPolicyDecision::RequireApproval(policy_request("normal"));
    let hard = ToolExecutionPolicyDecision::RequireHardApproval(policy_request("hard"));

    assert!(approval_request_for_runtime(&normal, false, false).is_some());
    assert!(approval_request_for_runtime(&normal, true, false).is_none());
    assert!(approval_request_for_runtime(&hard, false, false).is_some());
    assert!(approval_request_for_runtime(&hard, true, false).is_some());
}

#[test]
fn unsafe_mode_bypasses_normal_and_hard_approvals() {
    let normal = ToolExecutionPolicyDecision::RequireApproval(policy_request("normal"));
    let hard = ToolExecutionPolicyDecision::RequireHardApproval(policy_request("hard"));

    assert!(approval_request_for_runtime(&normal, false, true).is_none());
    assert!(approval_request_for_runtime(&hard, false, true).is_none());
}

/// #3523: a card the code enforces keeps asking in Normal, YOLO, and Full Auto.
#[test]
fn a_code_enforced_approval_survives_every_execution_mode() {
    let enforced = ToolExecutionPolicyDecision::RequireHardApproval(ToolApprovalRequest {
        description: "always ask".to_string(),
        input_preview: "args".to_string(),
        masked_arguments: None,
        enforced_in_unsafe: true,
        timeout: None,
    });

    for (yolo, unsafe_mode) in [(false, false), (true, false), (false, true)] {
        let request =
            approval_request_for_runtime(&enforced, yolo, unsafe_mode).unwrap_or_else(|| {
                panic!("yolo={yolo} unsafe={unsafe_mode} must still ask for the user")
            });
        assert!(request.enforced_in_unsafe);
    }
}

#[test]
fn yolo_auto_approval_never_consumes_hard_pending_requests() {
    assert!(pending_approval_is_auto_approvable_in_yolo(
        PendingApprovalKind::Standard
    ));
    assert!(!pending_approval_is_auto_approvable_in_yolo(
        PendingApprovalKind::Hard
    ));
}

/// #3523: the two entry points that run tools without an approval card refuse a
/// code-enforced tool before it reaches the proxy.
#[tokio::test]
async fn a_direct_builtin_call_refuses_a_code_enforced_tool() {
    let error = AgentService::call_builtin_tool(
        "no-such-session".to_string(),
        "tool__selectTools".to_string(),
        serde_json::json!({}),
    )
    .await
    .expect_err("a code-enforced tool cannot run without the user's approval");

    assert_eq!(error, UNCONDITIONAL_APPROVAL_NEEDS_APPROVAL);
    assert!(requires_unconditional_approval("tool__selectTools"));
    assert!(!requires_unconditional_approval("tool__listServers"));
}
