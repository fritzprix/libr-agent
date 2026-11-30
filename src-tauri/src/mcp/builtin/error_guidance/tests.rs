use super::*;
use crate::mcp::types::MCPContent;

#[test]
fn test_error_guidance_formatting() {
    let error = ErrorGuidance::new(
        ErrorCategory::ResourceNotFound,
        "Session 'abc123' not found",
        ToolGroup::Browser,
    );

    let result = error.to_mcp_result();

    assert!(result.is_error == Some(true));

    if let Some(content) = result.content {
        if let Some(MCPContent::Text { text }) = content.first() {
            assert!(text.contains("✗"));
            assert!(text.contains("💡 Suggested Recovery:"));
            assert!(text.contains("Session 'abc123' not found"));
            assert!(text.contains("1. "));
        }
    }
}

#[test]
fn test_internal_error_guidance_is_informational() {
    let error = ErrorGuidance::new(
        ErrorCategory::InternalError,
        "Database connection dropped",
        ToolGroup::Knowledge,
    );

    let result = error.to_mcp_result();

    assert_eq!(result.is_error, Some(false));

    if let Some(content) = result.content {
        if let Some(MCPContent::Text { text }) = content.first() {
            assert!(text.contains("Notice:"));
            assert!(text.contains("💡 Optional Guidance:"));
        }
    }
}

#[test]
fn test_success_hint_formatting() {
    let hint = SuccessHint::new(
        "Todo created successfully",
        vec![
            "Use planning__getCurrentState to see all todos".to_string(),
            "Use planning__updateTodo(todoId=..., action='done') to mark as complete".to_string(),
        ],
    );

    let result = hint.to_mcp_result();

    assert!(result.is_error == Some(false));

    if let Some(content) = result.content {
        if let Some(MCPContent::Text { text, .. }) = content.first() {
            assert!(text.contains("✓"));
            assert!(text.contains("💡 Suggested Follow-ups:"));
            assert!(text.contains("Todo created successfully"));
        }
    }
}

#[test]
fn test_tool_group_isolation_browser() {
    let error = ErrorGuidance::new(
        ErrorCategory::ResourceNotFound,
        "Session not found",
        ToolGroup::Browser,
    );

    // Should suggest browser tools only
    assert!(error
        .guidance
        .iter()
        .any(|g| g.contains("browser__createSession")));
    assert!(!error
        .guidance
        .iter()
        .any(|g| g.contains("planning__addTodo"))); // Should not suggest planning tools
}

#[test]
fn test_tool_group_isolation_planning() {
    let error = ErrorGuidance::new(
        ErrorCategory::DuplicateResource,
        "Todo already exists",
        ToolGroup::Planning,
    );

    // Should suggest planning tools only
    assert!(error
        .guidance
        .iter()
        .any(|g| g.contains("planning__getCurrentState")));
    assert!(!error
        .guidance
        .iter()
        .any(|g| g.contains("browser__navigateToUrl"))); // Should not suggest browser tools
}

#[test]
fn empty_guidance_omits_suggested_recovery_section() {
    let result = guided_error(
        ErrorCategory::OperationFailed,
        "Command failed with exit code: 1\n\nError output:\nboom",
        ToolGroup::Workspace,
    )
    .guidance(Vec::new())
    .to_mcp_result();

    let content = result.content.expect("Expected MCPResult.content");
    let MCPContent::Text { text, .. } = content
        .first()
        .expect("Expected at least one content item")
        .clone()
    else {
        panic!("Expected Text content");
    };

    assert!(text.contains("✗"));
    assert!(text.contains("boom"));
    assert!(
        !text.contains("Suggested Recovery"),
        "empty guidance must not render a recovery header: {text}"
    );
}

#[test]
fn test_guided_error_builder_uses_default_guidance() {
    let result = guided_error(
        ErrorCategory::ResourceNotFound,
        "Session 'abc123' not found",
        ToolGroup::Browser,
    )
    .to_mcp_result();

    assert!(result.is_error == Some(true));

    let content = result.content.expect("Expected MCPResult.content");
    let MCPContent::Text { text, .. } = content
        .first()
        .expect("Expected at least one content item")
        .clone()
    else {
        panic!("Expected Text content");
    };

    // Default guidance for (ResourceNotFound, Browser) includes browser__createSession.
    assert!(text.contains("browser__createSession"));
    assert!(text.contains("✗"));
    assert!(text.contains("💡 Suggested Recovery:"));
}

#[test]
fn test_timeout_guided_error_builder_is_informational() {
    let result = guided_error(
        ErrorCategory::Timeout,
        "Waiting for browser session timed out",
        ToolGroup::Browser,
    )
    .to_mcp_result();

    assert_eq!(result.is_error, Some(false));

    let content = result.content.expect("Expected MCPResult.content");
    let MCPContent::Text { text } = content
        .first()
        .expect("Expected at least one content item")
        .clone()
    else {
        panic!("Expected Text content");
    };

    assert!(text.contains("Notice:"));
    assert!(text.contains("💡 Optional Guidance:"));
}

#[test]
fn test_guided_error_builder_allows_override_guidance() {
    let result = guided_error(ErrorCategory::InvalidInput, "Bad input", ToolGroup::UI)
        .guidance(vec!["Use ui__askUser with inputType='text'".to_string()])
        .to_mcp_result();

    let content = result.content.expect("Expected MCPResult.content");
    let MCPContent::Text { text, .. } = content
        .first()
        .expect("Expected at least one content item")
        .clone()
    else {
        panic!("Expected Text content");
    };

    // Should contain the override guidance, and should not need to match UI defaults.
    assert!(text.contains("1. Use ui__askUser with inputType='text'"));
}

#[test]
fn wait_for_process_hint_states_both_behaviors_without_scenarios() {
    for hint in [
        wait_for_process_hint(Some("proc-1")),
        wait_for_process_hint(None),
    ] {
        assert!(hint.contains("block until the process exits"), "{hint}");
        assert!(
            hint.contains("timeout 0 returns the current status"),
            "{hint}"
        );
        // Tool contract only: no user scenario and no steering away from other tools.
        for forbidden in [
            "notify",
            "tell",
            "report",
            "done",
            "scheduleCallback",
            "runShell",
            "instead",
        ] {
            assert!(!hint.contains(forbidden), "{forbidden} in {hint}");
        }
    }
    assert!(wait_for_process_hint(Some("proc-1")).contains("\"proc-1\""));
    assert!(wait_for_process_hint(None).contains("(processId,"));
}

#[test]
fn static_process_hints_use_the_shared_wait_contract() {
    for tool in ["spawnProcess", "readProcessOutput"] {
        let hints = SuccessHint::for_tool(tool, ToolGroup::Workspace);
        assert!(
            hints.contains(&wait_for_process_hint(None)),
            "{tool}: {hints:?}"
        );
    }
}
