// Tool-result classification and content tests.
//
// Test bodies moved verbatim from the former monolith (#3446).
use super::harness::*;

#[test]
fn test_classify_tool_result_accepts_expected_unseen_id() {
    let pending = mock_pending_execution(&["call-1", "call-2"], &["call-1"]);
    let result = classify_tool_result(&pending, "call-2");
    assert_eq!(result, ToolResultAcceptance::Accept);
}

#[test]
fn test_classify_tool_result_rejects_stale_id() {
    let pending = mock_pending_execution(&["call-1", "call-2"], &["call-1"]);
    let result = classify_tool_result(&pending, "call-999");
    assert_eq!(result, ToolResultAcceptance::Stale);
}

#[test]
fn test_classify_tool_result_rejects_duplicate_id() {
    let pending = mock_pending_execution(&["call-1", "call-2"], &["call-1"]);
    let result = classify_tool_result(&pending, "call-1");
    assert_eq!(result, ToolResultAcceptance::Duplicate);
}

// ─── Tool result message builder tests ───────────────────────────────────────

#[test]
fn test_tool_result_with_structured_content() {
    let session_id = "test-session";
    let tool_call_id = "call-123";
    let content = vec![MCPContent::Text {
        text: "Test result".to_string(),
    }];

    let message =
        create_tool_result_message_with_content(session_id, tool_call_id, content, None, false);

    // No double wrapping
    assert_eq!(message.content.len(), 1);
    assert_eq!(message.role, "tool");
    assert_eq!(message.tool_call_id, Some(tool_call_id.to_string()));

    match &message.content[0] {
        MCPContent::Text { text, .. } => {
            assert_eq!(text, "Test result");
            assert!(!text.contains("\"content\""), "should not be JSON-wrapped");
            assert!(!text.starts_with('{'), "should not be JSON-wrapped");
        }
        _ => panic!("Expected text content"),
    }
}

#[test]
fn test_tool_result_fallback_to_string() {
    let session_id = "test-session";
    let tool_call_id = "call-123";
    let content_str = "Plain text result";

    let message =
        create_tool_result_message(session_id, tool_call_id, content_str.to_string(), None);

    assert_eq!(message.content.len(), 1);
    assert_eq!(message.role, "tool");
    assert_eq!(message.tool_call_id, Some(tool_call_id.to_string()));

    match &message.content[0] {
        MCPContent::Text { text, .. } => assert_eq!(text, content_str),
        _ => panic!("Expected text content"),
    }
}

#[test]
fn test_error_tool_result() {
    let session_id = "test-session";
    let tool_call_id = "call-123";
    let error_msg = "Tool execution failed";

    let message = create_error_tool_result(session_id, tool_call_id, error_msg, None);

    assert_eq!(message.role, "tool");
    assert_eq!(message.tool_call_id, Some(tool_call_id.to_string()));
    assert_eq!(message.content.len(), 1);

    match &message.content[0] {
        MCPContent::Text { text, .. } => assert!(text.contains(error_msg)),
        _ => panic!("Expected text content"),
    }
}

#[test]
fn test_multiple_content_items() {
    let session_id = "test-session";
    let tool_call_id = "call-123";
    let content = vec![
        MCPContent::Text {
            text: "First item".to_string(),
        },
        MCPContent::Text {
            text: "Second item".to_string(),
        },
    ];

    let message =
        create_tool_result_message_with_content(session_id, tool_call_id, content, None, false);

    assert_eq!(message.content.len(), 2);

    match &message.content[0] {
        MCPContent::Text { text, .. } => assert_eq!(text, "First item"),
        _ => panic!("Expected text content at index 0"),
    }
    match &message.content[1] {
        MCPContent::Text { text, .. } => assert_eq!(text, "Second item"),
        _ => panic!("Expected text content at index 1"),
    }
}
