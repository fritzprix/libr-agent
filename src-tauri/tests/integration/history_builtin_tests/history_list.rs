//! `listSessions` behaviour tests (#3681): session filtering and stable
//! pagination ordering. Test bodies moved verbatim from the former
//! `history_builtin_tests.rs` monolith.
use super::harness::*;

#[tokio::test]
async fn history_list_filters_sessions_and_exposes_ids() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    let result = server
        .call_tool(
            "listSessions",
            json!({
                "agentId": "agent-alpha",
                "status": "idle",
                "page": 1,
                "pageSize": 10
            }),
            None,
        )
        .await
        .expect("list should succeed");

    assert_eq!(result.is_error, Some(false));
    let text = extract_text_content(&result);
    assert!(text.contains("history-session-a"));
    assert!(!text.contains("history-session-b"));
    assert!(text.contains("Use history__readSession(sessionId=\"...\")"));

    let structured = result
        .structured_content
        .expect("structured content expected");
    assert_eq!(structured["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(structured["sessions"][0]["sessionId"], "history-session-a");
    assert_eq!(structured["sessions"][0]["messageCount"], 4);
}

#[tokio::test]
async fn history_list_is_stably_sorted_for_pagination() {
    let _guard = TEST_GUARD.lock().await;
    let db = seed_history_fixture().await;
    let server = HistoryServer::new("history-session-a".to_string(), db)
        .await
        .expect("server should initialize");

    let first_page = server
        .call_tool(
            "listSessions",
            json!({
                "page": 1,
                "pageSize": 1
            }),
            None,
        )
        .await
        .expect("first list page should succeed");
    let first_structured = first_page
        .structured_content
        .expect("structured content expected");
    assert_eq!(
        first_structured["sessions"][0]["sessionId"],
        "history-session-b"
    );

    let second_page = server
        .call_tool(
            "listSessions",
            json!({
                "page": 2,
                "pageSize": 1
            }),
            None,
        )
        .await
        .expect("second list page should succeed");
    let second_structured = second_page
        .structured_content
        .expect("structured content expected");
    assert_eq!(
        second_structured["sessions"][0]["sessionId"],
        "history-session-a"
    );
}
