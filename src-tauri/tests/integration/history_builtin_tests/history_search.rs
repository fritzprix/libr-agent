//! `searchMessages` behaviour tests (#3681): filtered snippets,
//! multibyte safety, and missing-session handling. Test bodies moved
//! verbatim from the former `history_builtin_tests.rs` monolith.
use super::harness::*;

#[tokio::test]
async fn history_search_returns_filtered_snippets() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    let result = server
        .call_tool(
            "searchHistory",
            json!({
                "query": "knowledge extraction summary",
                "agentId": "agent-alpha",
                "roles": ["assistant"],
                "page": 1,
                "pageSize": 10
            }),
            Some("history-session-a".to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(text.contains("history-message-a2"));
    assert!(!text.contains("history-message-b1"));
    assert!(text.contains("`history-session-a`"));
    assert!(text.contains("Use history__readSession(sessionId=\"...\")"));
    assert!(text.contains("Use history__readMessage(messageId=\"...\")"));

    let structured = result
        .structured_content
        .expect("structured content expected");
    let matches = structured["matches"].as_array().expect("matches array");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["sessionId"], "history-session-a");
    assert_eq!(matches[0]["messageId"], "history-message-a2");
    assert_eq!(matches[0]["role"], "assistant");
    assert!(matches[0]["snippet"]
        .as_str()
        .expect("snippet")
        .contains("Knowledge extraction summary"));
}

#[tokio::test]
async fn history_search_handles_multibyte_snippets_without_panic() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    let result = server
        .call_tool(
            "searchHistory",
            json!({
                "query": "HEADER",
                "agentId": "agent-alpha",
                "roles": ["assistant"],
                "page": 1,
                "pageSize": 10
            }),
            Some("history-session-a".to_string()),
        )
        .await
        .expect("search should succeed");

    assert_eq!(result.is_error, Some(false));
    let structured = result
        .structured_content
        .expect("structured content expected");
    let matches = structured["matches"].as_array().expect("matches array");
    assert!(
        matches
            .iter()
            .any(|item| item["messageId"] == "history-message-unicode"),
        "unicode message should appear in search matches"
    );
    let unicode_match = matches
        .iter()
        .find(|item| item["messageId"] == "history-message-unicode")
        .expect("unicode match");
    assert!(unicode_match["snippet"]
        .as_str()
        .expect("snippet")
        .contains('낮'));
}

#[tokio::test]
async fn history_search_reports_missing_session_as_not_found() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    let result = server
        .call_tool(
            "searchHistory",
            json!({
                "query": "history",
                "sessionId": "missing-session"
            }),
            Some("history-session-a".to_string()),
        )
        .await
        .expect("search should return an MCP error result");

    assert_eq!(result.is_error, Some(true));
    let text = extract_text_content(&result);
    assert!(text.contains("Session 'missing-session' not found"));
    assert!(!text.contains("did not match the provided filters"));
}
