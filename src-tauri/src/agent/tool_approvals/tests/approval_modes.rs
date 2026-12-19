//! Execution-mode gates and pattern-matching approval tests (#3683).
//!
//! Test bodies moved verbatim from the former single-file
//! `tests.rs`; `use super::super::*;` resolves the same items the
//! monolith's `use super::*;` did. File-relative paths (`include_str!`,
//! qualified `super::` calls) were rebased one level for the new depth.

use super::super::*;

#[tokio::test]
async fn browser_create_session_allows_without_special_profile_gate() {
    let decision = evaluate_tool_execution_policy(
        "browser__createSession",
        &serde_json::json!({
            "url": "https://example.com"
        }),
    )
    .await;

    assert!(matches!(decision, ToolExecutionPolicyDecision::Allow));
}

#[tokio::test]
async fn run_shell_script_is_evaluated_by_shell_policy() {
    let decision = evaluate_tool_execution_policy(
        "workspace__runShell",
        &serde_json::json!({ "script": "echo start\neval \"$PAYLOAD\"\n" }),
    )
    .await;

    match decision {
        ToolExecutionPolicyDecision::RequireHardApproval(request) => {
            assert!(
                request.input_preview.contains("eval"),
                "preview should show the script: {}",
                request.input_preview
            );
        }
        _ => panic!("script with eval must require hard approval"),
    }
}

#[test]
fn test_pattern_matching() {
    let config = ToolApprovalsConfig {
        requires_approval: vec![
            "workspace__writeFile".to_string(),
            "filesystem__*".to_string(),
        ],
        requires_hard_approval: vec![],
    };

    // Exact match
    let mut requires = false;
    for pattern in &config.requires_approval {
        if pattern == "workspace__writeFile" {
            requires = true;
        }
    }
    assert!(requires);

    // Wildcard match
    requires = false;
    let tool_name = "filesystem__deleteFile";
    for pattern in &config.requires_approval {
        if pattern.ends_with('*') {
            let prefix = &pattern[..pattern.len() - 1];
            if tool_name.starts_with(prefix) {
                requires = true;
            }
        }
    }
    assert!(requires);

    // No match
    requires = false;
    let tool_name = "browser__navigate";
    for pattern in &config.requires_approval {
        if pattern == tool_name {
            requires = true;
        }
    }
    assert!(!requires);
}

#[test]
fn unsafe_mode_skips_blocks_except_enforced_ones() {
    let bypassable = ToolExecutionPolicyDecision::Block(BlockedToolExecution {
        message: "blocked".to_string(),
        enforced_in_unsafe: false,
    });
    let enforced = ToolExecutionPolicyDecision::Block(BlockedToolExecution {
        message: "blocked".to_string(),
        enforced_in_unsafe: true,
    });

    assert!(blocked_execution_for_runtime(&bypassable, false).is_some());
    assert!(blocked_execution_for_runtime(&bypassable, true).is_none());
    assert!(blocked_execution_for_runtime(&enforced, true).is_some());
}
