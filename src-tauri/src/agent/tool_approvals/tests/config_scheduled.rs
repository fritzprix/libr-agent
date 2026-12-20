//! Config-loading and scheduled-task approval tests (#3683).
//!
//! Test bodies moved verbatim from the former single-file
//! `tests.rs`; `use super::super::*;` resolves the same items the
//! monolith's `use super::*;` did. File-relative paths (`include_str!`,
//! qualified `super::` calls) were rebased one level for the new depth.

use super::super::*;

#[test]
fn test_fallback_config_loads_properly() {
    let default_config_str = include_str!("../../../mcp/builtin/workspace/sensitive_tools.json");
    let config: ToolApprovalsConfig = serde_json::from_str(default_config_str).unwrap_or_default();

    assert!(!config.requires_approval.is_empty());
    assert!(config
        .requires_approval
        .contains(&"workspace__writeFile".to_string()));
    assert!(config
        .requires_approval
        .contains(&"workspace__editObject".to_string()));
    assert!(config
        .requires_approval
        .contains(&"scheduled_task__createScheduledTask".to_string()));
    assert!(config
        .requires_approval
        .contains(&"scheduled_task__scheduleCallback".to_string()));
    assert!(config
        .requires_approval
        .contains(&"scheduled_task__updateScheduledTask".to_string()));
    assert!(config
        .requires_approval
        .contains(&"scheduled_task__toggleScheduledTask".to_string()));
    assert!(config
        .requires_approval
        .contains(&"scheduled_task__deleteScheduledTask".to_string()));
    assert!(config
        .requires_hard_approval
        .contains(&"media__deployAssistPlugin".to_string()));
    assert!(!config
        .requires_approval
        .contains(&"media__deployAssistPlugin".to_string()));
}

#[tokio::test]
async fn scheduled_task_mutating_tools_require_approval() {
    for tool_name in [
        "scheduled_task__createScheduledTask",
        "scheduled_task__scheduleCallback",
        "scheduled_task__updateScheduledTask",
        "scheduled_task__toggleScheduledTask",
        "scheduled_task__deleteScheduledTask",
    ] {
        assert!(
            is_approval_required(tool_name).await,
            "{tool_name} should require approval"
        );
    }

    for tool_name in [
        "scheduled_task__listScheduledTasks",
        "scheduled_task__getScheduledTask",
    ] {
        assert!(
            !is_approval_required(tool_name).await,
            "{tool_name} should not require approval"
        );
    }
}

#[tokio::test]
async fn scheduled_task_create_policy_returns_require_approval() {
    let decision = evaluate_tool_execution_policy(
        "scheduled_task__createScheduledTask",
        &serde_json::json!({
            "name": "Daily sync",
            "cronExpression": "0 9 * * *",
            "assistantId": "assistant-1",
            "message": "Run daily sync"
        }),
    )
    .await;

    assert!(matches!(
        decision,
        ToolExecutionPolicyDecision::RequireApproval(_)
    ));
}
