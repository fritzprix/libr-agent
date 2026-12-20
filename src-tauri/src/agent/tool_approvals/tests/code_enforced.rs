//! Code-enforced tool approval tests (#3683).
//!
//! Test bodies moved verbatim from the former single-file
//! `tests.rs`; `use super::super::*;` resolves the same items the
//! monolith's `use super::*;` did. File-relative paths (`include_str!`,
//! qualified `super::` calls) were rebased one level for the new depth.

use super::super::*;

/// #3523: the code list is not a config row. A user config with empty lists —
/// the shape that used to drop the bundled sensitive tools — leaves it enforced.
#[test]
fn a_code_enforced_tool_survives_an_empty_user_config() {
    let empty = ToolApprovalsConfig::default();
    assert!(!requires_approval_by_config(&empty, "tool__selectTools"));
    assert!(!requires_hard_approval_by_config(
        &empty,
        "tool__selectTools"
    ));
    assert!(requires_unconditional_approval("tool__selectTools"));
    assert!(!requires_unconditional_approval("tool__listServers"));
}

#[tokio::test]
async fn a_code_enforced_tool_gets_a_hard_approval_that_stops_waiting() {
    // Serialized with `tool_selection_blocks_in_a_headless_run`: that test flips
    // a process-global marker this decision also reads.
    let _guard = crate::state::lock_test_global_state().await;
    let decision =
        evaluate_tool_execution_policy("tool__selectTools", &serde_json::json!({})).await;
    let ToolExecutionPolicyDecision::RequireHardApproval(request) = decision else {
        panic!("a code-enforced tool needs a hard approval, got {decision:?}");
    };
    assert!(request.enforced_in_unsafe);
    assert_eq!(request.timeout, Some(UNCONDITIONAL_APPROVAL_TIMEOUT));

    // A policy row keeps waiting for the user, as before.
    let decision = evaluate_tool_execution_policy(
        "tool__registerServer",
        &serde_json::json!({
            "name": "stocks",
            "transport": { "type": "stdio", "command": "npx", "args": ["-y", "stocks"] }
        }),
    )
    .await;
    let ToolExecutionPolicyDecision::RequireHardApproval(request) = decision else {
        panic!("expected hard approval, got {decision:?}");
    };
    assert!(!request.enforced_in_unsafe);
    assert_eq!(request.timeout, None);
}

#[test]
fn a_direct_call_names_the_approval_it_cannot_collect() {
    let empty = serde_json::json!({});
    assert_eq!(
        direct_call_refusal("tool__selectTools", &empty),
        Some(UNCONDITIONAL_APPROVAL_NEEDS_APPROVAL)
    );
    assert_eq!(
        direct_call_refusal(
            "workspace__runShell",
            &serde_json::json!({ "command": "id", "asRoot": true })
        ),
        Some(ROOT_EXECUTION_NEEDS_APPROVAL)
    );
    assert_eq!(direct_call_refusal("tool__listServers", &empty), None);
    assert_eq!(
        direct_call_refusal(
            "workspace__runShell",
            &serde_json::json!({ "command": "ls" })
        ),
        None
    );
}

/// #3523 AC2: the code-enforced hard approval survives Normal, YOLO, and
/// Unsafe modes. Kept in the lib test module so every platform runs it; the
/// same check lives in `tests/integration/approval_runtime_tests.rs`, which is
/// `#![cfg(not(windows))]`.
#[test]
fn a_code_enforced_hard_approval_survives_every_execution_mode() {
    let enforced = ToolExecutionPolicyDecision::RequireHardApproval(ToolApprovalRequest {
        description: "always ask".to_string(),
        input_preview: "args".to_string(),
        masked_arguments: None,
        enforced_in_unsafe: true,
        timeout: None,
    });

    for (yolo, unsafe_mode) in [(false, false), (true, false), (false, true)] {
        let request = approval_request_for_runtime(&enforced, yolo, unsafe_mode)
            .unwrap_or_else(|| panic!("yolo={yolo} unsafe={unsafe_mode} must still ask"));
        assert!(request.enforced_in_unsafe);
    }

    // A policy-row hard approval is still bypassed by Unsafe, as before.
    let policy_row = ToolExecutionPolicyDecision::RequireHardApproval(ToolApprovalRequest {
        description: "policy".to_string(),
        input_preview: "args".to_string(),
        masked_arguments: None,
        enforced_in_unsafe: false,
        timeout: None,
    });
    assert!(approval_request_for_runtime(&policy_row, false, false).is_some());
    assert!(approval_request_for_runtime(&policy_row, true, false).is_some());
    assert!(approval_request_for_runtime(&policy_row, false, true).is_none());
}
