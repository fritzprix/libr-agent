//! Canonical tool-name matching tests (#3683).
//!
//! Test bodies moved verbatim from the former single-file
//! `tests.rs`; `use super::super::*;` resolves the same items the
//! monolith's `use super::*;` did. File-relative paths (`include_str!`,
//! qualified `super::` calls) were rebased one level for the new depth.

use super::super::*;

/// #3519 G1.1: a headless run has no one to ask, so `tool__selectTools` has to
/// refuse up front instead of opening an approval card that would hang the run.
/// This drives the runtime marker rather than argv, because that is the half
/// argv scanning cannot see (`libragent-cli` carries no headless flag).
#[tokio::test]
async fn tool_selection_blocks_in_a_headless_run() {
    let _guard = crate::state::lock_test_global_state().await;
    crate::headless::set_headless_marker_for_test(true);

    let decision =
        evaluate_tool_execution_policy("tool__selectTools", &serde_json::json!({})).await;
    let ToolExecutionPolicyDecision::Block(blocked) = decision else {
        panic!("a headless run must block tool selection, got {decision:?}");
    };
    assert!(blocked.enforced_in_unsafe);
    assert!(
        blocked.message.contains("no one to ask"),
        "{}",
        blocked.message
    );

    // Leave the suite a non-headless run: the marker outlives this test.
    crate::headless::set_headless_marker_for_test(false);
}

#[test]
fn canonical_tool_name_normalizes_only_the_builtin_server_part() {
    assert_eq!(
        super::super::canonical_tool_name("TOOL__selectTools"),
        "tool__selectTools"
    );
    assert_eq!(
        super::super::canonical_tool_name(" tool__selectTools"),
        "tool__selectTools"
    );
    assert_eq!(
        super::super::canonical_tool_name("scheduled-task__createScheduledTask"),
        "scheduled_task__createScheduledTask"
    );
    assert_eq!(
        super::super::canonical_tool_name("github__search"),
        "github__search"
    );
    assert_eq!(super::super::canonical_tool_name("runShell"), "runShell");
}

#[tokio::test]
async fn non_canonical_builtin_spellings_get_the_code_enforced_card() {
    let _guard = crate::state::lock_test_global_state().await;
    for spelling in ["TOOL__selectTools", " tool__selectTools"] {
        let decision = evaluate_tool_execution_policy(spelling, &serde_json::json!({})).await;
        match decision {
            ToolExecutionPolicyDecision::RequireHardApproval(request) => {
                assert!(request.enforced_in_unsafe, "{spelling}");
            }
            other => panic!("{spelling} got {other:?}"),
        }
    }
}

#[tokio::test]
async fn non_canonical_spellings_still_match_config_listed_tools() {
    let _guard = crate::state::lock_test_global_state().await;
    for spelling in [
        "WORKSPACE__writeFile",
        "scheduled-task__createScheduledTask",
    ] {
        let decision = evaluate_tool_execution_policy(spelling, &serde_json::json!({})).await;
        assert!(
            matches!(decision, ToolExecutionPolicyDecision::RequireApproval(_)),
            "{spelling} got {decision:?}"
        );
    }
}

#[test]
fn direct_call_refusal_covers_non_canonical_builtin_spellings() {
    for spelling in ["TOOL__selectTools", " tool__selectTools"] {
        assert!(
            super::super::direct_call_refusal(spelling, &serde_json::json!({})).is_some(),
            "{spelling}"
        );
    }
    assert!(super::super::direct_call_refusal("github__search", &serde_json::json!({})).is_none());
}

#[tokio::test]
async fn external_tool_names_keep_their_exact_match() {
    let _guard = crate::state::lock_test_global_state().await;
    let decision = evaluate_tool_execution_policy("GITHUB__search", &serde_json::json!({})).await;
    assert!(matches!(decision, ToolExecutionPolicyDecision::Allow));
}
